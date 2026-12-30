//! Opens Rojo projects, from a GitHub link or a folder, and keeps their scripts in sync with Studio.

use crate::cdn::{download_verified, ProgressCallback, ProgressEvent};
use crate::i18n::{t, tf};
use crate::paths::AppPaths;
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

/// The plugin only talks to a server of its own version, so both come from this release.
const VERSION: &str = "7.8.1";
const SERVER_SHA256: &str =
    "sha256:4d451aa970f3c5f2bd28382fab7998c4e4e15c2090ba5dbd59b807d6eeacd863";
const PLUGIN_SHA256: &str =
    "sha256:34025530f334bdd317bc3a4db930234192beec3130c3e31a204dce8ed6577e73";
/// Where the plugin looks for a server unless told otherwise.
const PORT: u16 = 34872;
/// The folder Studio uses for the Rojo plugin installed from the Creator Store.
const STORE_PLUGIN_ID: &str = "13916111004";

/// What the user asked to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    GitHub {
        owner: String,
        repo: String,
        branch: Option<String>,
    },
    /// The project file inside a folder on this computer.
    Local(PathBuf),
}

impl Source {
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        if input.is_empty() {
            return None;
        }
        let path = Path::new(input);
        if path.is_dir() {
            return find_project_file(&path.canonicalize().ok()?).map(Self::Local);
        }
        if path.is_file() {
            let is_project = input.ends_with(".project.json") && !is_own_project(path);
            return is_project
                .then(|| path.canonicalize().ok())
                .flatten()
                .map(Self::Local);
        }
        Self::parse_github(input)
    }

    fn parse_github(link: &str) -> Option<Self> {
        let link = link.split(['?', '#']).next()?;
        let rest = link
            .strip_prefix("https://")
            .or_else(|| link.strip_prefix("http://"))
            .unwrap_or(link);
        let rest = rest.strip_prefix("www.").unwrap_or(rest);
        let rest = rest
            .strip_prefix("github.com/")
            .or_else(|| rest.strip_prefix("git@github.com:"))?;

        let mut parts = rest.trim_end_matches('/').splitn(4, '/');
        let owner = parts.next()?;
        let repo = parts.next()?.trim_end_matches(".git");
        let branch = match (parts.next(), parts.next()) {
            (Some("tree"), Some(branch)) => Some(branch),
            _ => None,
        };
        if !is_safe_name(owner) || !is_safe_name(repo) {
            return None;
        }
        if branch.is_some_and(|b| b.split('/').any(|part| !is_safe_name(part))) {
            return None;
        }
        Some(Self::GitHub {
            owner: owner.to_string(),
            repo: repo.to_string(),
            branch: branch.map(str::to_string),
        })
    }

    /// Where the project lives on this computer, even if it was not downloaded yet.
    pub fn folder(&self, paths: &AppPaths) -> PathBuf {
        match self {
            Self::GitHub { owner, repo, .. } => paths.projects_dir.join(owner).join(repo),
            Self::Local(file) => file.parent().unwrap_or(file).to_path_buf(),
        }
    }

    pub fn project_file(&self, paths: &AppPaths) -> Result<PathBuf> {
        let folder = match self {
            Self::Local(file) => return Ok(file.clone()),
            Self::GitHub { .. } => self.folder(paths),
        };
        find_project_file(&folder).with_context(|| {
            format!(
                "This is not a Rojo project: {} has no default.project.json",
                folder.display()
            )
        })
    }

    /// The place built from the project. It is outside the folder so it never shows up in Git.
    pub fn place_file(&self, paths: &AppPaths) -> PathBuf {
        let folder = self.folder(paths);
        let mut name = folder.file_name().unwrap_or_default().to_os_string();
        name.push(".rbxl");
        folder.with_file_name(name)
    }
}

/// Safe as a folder name and as an argument for git.
pub fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '.'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

const FIRST_BUILD_FILE: &str = "linblox-start.project.json";

/// Projects made by the AI creator have their own format, which Rojo can't read, and the starting
/// map of a new project is not meant to be synced.
fn is_own_project(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == "linblox.project.json" || name == FIRST_BUILD_FILE)
}

fn find_project_file(dir: &Path) -> Option<PathBuf> {
    let main = dir.join("default.project.json");
    if main.is_file() {
        return Some(main);
    }
    let mut others: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|p| p.to_string_lossy().ends_with(".project.json") && !is_own_project(p))
        .collect();
    others.sort();
    others.into_iter().next()
}

/// Downloads the project if needed and returns the place to open in Studio.
pub async fn prepare(
    client: &reqwest::Client,
    paths: &AppPaths,
    source: &Source,
    on_progress: Option<ProgressCallback>,
) -> Result<PathBuf> {
    let report = |detail: String| {
        if let Some(cb) = &on_progress {
            cb(ProgressEvent {
                stage: "Opening project".to_string(),
                detail,
                fraction: 0.05,
            });
        }
    };

    if let Source::GitHub {
        owner,
        repo,
        branch,
    } = source
    {
        report(tf("Getting {}/{} from GitHub...", &[&owner, &repo]));
        let folder = source.folder(paths);
        let url = format!("https://github.com/{owner}/{repo}.git");
        let branch = branch.clone();
        tokio::task::spawn_blocking(move || download_or_update(&url, branch.as_deref(), &folder))
            .await??;
    }

    let project = source.project_file(paths)?;

    report(t("Preparing Rojo..."));
    let rojo = ensure_installed(client, paths).await?;
    if let Err(e) = ensure_plugin(client, paths).await {
        tracing::warn!("Could not install the Rojo plugin: {e:#}");
    }

    // Studio saves into this file, so building it again would throw away the user's work.
    let place = source.place_file(paths);
    if !place.exists() {
        report(t("Building the place..."));
        let out = place.clone();
        tokio::task::spawn_blocking(move || {
            let start = first_build_file(&project);
            let project = if start.is_file() { start } else { project };
            build_place(&rojo, &project, &out)
        })
        .await??;
    }
    Ok(place)
}

pub fn git() -> Command {
    let mut cmd = Command::new("git");
    // Without a terminal, a private repository would wait for a password forever.
    cmd.env("GIT_TERMINAL_PROMPT", "0").stdin(Stdio::null());
    // Private repositories work for people signed in with GitHub's own tool, with nothing to set up.
    if let Some(gh) = find_gh() {
        cmd.arg("-c").arg(format!(
            "credential.https://github.com.helper=!'{}' auth git-credential",
            gh.display()
        ));
    }
    cmd
}

/// The app menu often starts programs without `~/.local/bin` in `PATH`.
pub fn find_gh() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(dirs::home_dir().map(|home| home.join(".local/bin")))
        .map(|dir| dir.join("gh"))
        .find(|gh| gh.is_file() && !gh.to_string_lossy().contains('\''))
}

pub fn run_git(cmd: &mut Command) -> Result<Output> {
    cmd.output()
        .context("Could not run git. Install the package \"git\" and try again")
}

/// Clones the repository, or brings an existing copy up to date without touching local changes.
fn download_or_update(url: &str, branch: Option<&str>, folder: &Path) -> Result<()> {
    if folder.join(".git").exists() {
        let pulled = run_git(git().arg("-C").arg(folder).args(["pull", "--ff-only"]))?;
        if !pulled.status.success() {
            tracing::warn!(
                "Opening the copy on this computer, which could not be updated: {}",
                String::from_utf8_lossy(&pulled.stderr).trim()
            );
        }
        return Ok(());
    }

    if let Some(parent) = folder.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut cmd = git();
    cmd.arg("clone");
    if let Some(branch) = branch {
        cmd.args(["--branch", branch]);
    }
    let cloned = run_git(cmd.arg("--").arg(url).arg(folder))?;
    if !cloned.status.success() {
        bail!(tf(
            "Could not download the project. Check the link. If the repository is private, sign in to GitHub with \"gh auth login\" first.\n\nDetails: {}",
            &[&String::from_utf8_lossy(&cloned.stderr).trim()],
        ));
    }
    Ok(())
}

/// The project that builds the place the first time. New projects keep their starting map there,
/// because Rojo would undo changes made in Studio to anything in the synced project.
pub fn first_build_file(project: &Path) -> PathBuf {
    project.with_file_name(FIRST_BUILD_FILE)
}

fn build_place(rojo: &Path, project: &Path, place: &Path) -> Result<()> {
    let building = place.with_extension("part.rbxl");
    let built = Command::new(rojo)
        .arg("build")
        .arg(project)
        .arg("--output")
        .arg(&building)
        .stdin(Stdio::null())
        .output()
        .context("Could not run Rojo")?;
    if !built.status.success() {
        let _ = fs::remove_file(&building);
        bail!(
            "Rojo could not build this project.\n\nDetails: {}",
            String::from_utf8_lossy(&built.stderr).trim()
        );
    }
    fs::rename(&building, place)?;
    Ok(())
}

fn asset_url(asset: &str) -> String {
    format!("https://github.com/rojo-rbx/rojo/releases/download/v{VERSION}/{asset}")
}

pub fn program(paths: &AppPaths) -> PathBuf {
    let tools = paths.data_dir.join("tools");
    tools.join(format!("rojo-{VERSION}")).join("rojo")
}

pub async fn ensure_installed(client: &reqwest::Client, paths: &AppPaths) -> Result<PathBuf> {
    let rojo = program(paths);
    if rojo.exists() {
        return Ok(rojo);
    }
    let dir = rojo.parent().context("no folder for Rojo")?;
    let zip_path = paths.downloads_dir.join(format!("rojo-{VERSION}.zip"));
    let url = asset_url(&format!("rojo-{VERSION}-linux-x86_64.zip"));
    download_verified(client, &url, Some(SERVER_SHA256), &zip_path)
        .await
        .context("Failed to download Rojo")?;

    fs::create_dir_all(dir)?;
    let mut archive = zip::ZipArchive::new(fs::File::open(&zip_path)?)?;
    let part = dir.join("rojo.part");
    std::io::copy(&mut archive.by_name("rojo")?, &mut fs::File::create(&part)?)?;
    fs::set_permissions(&part, fs::Permissions::from_mode(0o755))?;
    fs::rename(&part, &rojo)?;
    let _ = fs::remove_file(&zip_path);
    Ok(rojo)
}

/// Adds the Rojo plugin to Studio, unless the user already has one.
async fn ensure_plugin(client: &reqwest::Client, paths: &AppPaths) -> Result<()> {
    let ours = format!("LinbloxRojo-{VERSION}.rbxm");
    let dirs = paths.studio_plugin_dirs();
    if has_own_plugin(&paths.appdata_dir, &dirs) {
        return Ok(());
    }
    if dirs.iter().all(|dir| dir.join(&ours).exists()) {
        return Ok(());
    }
    let downloaded = paths.downloads_dir.join(&ours);
    download_verified(
        client,
        &asset_url("Rojo.rbxm"),
        Some(PLUGIN_SHA256),
        &downloaded,
    )
    .await?;
    for dir in dirs {
        fs::create_dir_all(&dir)?;
        // Two versions at once would fight over the same place.
        for old in fs::read_dir(&dir)?.flatten() {
            if old
                .file_name()
                .to_string_lossy()
                .starts_with("LinbloxRojo-")
            {
                fs::remove_file(old.path())?;
            }
        }
        fs::copy(&downloaded, dir.join(&ours))?;
    }
    fs::remove_file(&downloaded)?;
    Ok(())
}

fn has_own_plugin(appdata_dir: &Path, plugin_dirs: &[PathBuf]) -> bool {
    let from_file = plugin_dirs
        .iter()
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten())
        .any(|entry| {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            name.starts_with("rojo")
        });
    let from_store = fs::read_dir(appdata_dir.join("Roblox"))
        .into_iter()
        .flat_map(|users| users.flatten())
        .any(|user| {
            user.path()
                .join("InstalledPlugins")
                .join(STORE_PLUGIN_ID)
                .is_dir()
        });
    from_file || from_store
}

/// Every script of the project with the files it comes from, relative to the project's folder.
pub fn sourcemap(paths: &AppPaths, project: &Path) -> Result<Value> {
    let output = Command::new(program(paths))
        .arg("sourcemap")
        .arg(project)
        .stdin(Stdio::null())
        .output()
        .context("Could not run Rojo")?;
    if !output.status.success() {
        bail!(
            "Rojo could not read this project: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

/// The script file behind a node of the source map.
pub fn script_file(node: &Value) -> Option<String> {
    node["filePaths"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .find(|file| file.ends_with(".luau") || file.ends_with(".lua"))
        .map(str::to_string)
}

/// Sends changes in the project's files to Studio. Stops when dropped.
pub struct Server {
    process: Child,
    note: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.note);
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Assistants run in a process of their own, and learn from this file which project is open.
fn serving_note(paths: &AppPaths) -> PathBuf {
    paths.cache_dir.join("rojo-serving.json")
}

/// The project file being synced right now, by any Linblox process.
pub fn serving_project(paths: &AppPaths) -> Option<PathBuf> {
    let note = fs::read_to_string(serving_note(paths)).ok()?;
    let (pid, project): (u32, PathBuf) = serde_json::from_str(&note).ok()?;
    // The note outlives a crash, and the number may belong to another program by then.
    let running = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    (running == program(paths).canonicalize().ok()?).then_some(project)
}

/// Starts syncing. Call it from the main thread: the server ends with the thread that started it.
pub fn serve(paths: &AppPaths, source: &Source) -> Result<Server> {
    let project = source.project_file(paths)?;
    if std::net::TcpListener::bind(("127.0.0.1", PORT)).is_err() {
        bail!(tf(
            "Another project is already syncing on port {}",
            &[&PORT]
        ));
    }
    let log = fs::File::create(paths.logs_dir.join("rojo-latest.log"))?;
    let mut cmd = Command::new(program(paths));
    cmd.arg("serve")
        .arg(&project)
        .args(["--address", "127.0.0.1", "--port", &PORT.to_string()])
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
            Ok(())
        });
    }
    let process = cmd.spawn().context("Could not start Rojo")?;
    let note = serving_note(paths);
    if let Err(e) = fs::write(&note, serde_json::to_string(&(process.id(), &project))?) {
        tracing::warn!("Assistants won't save scripts in this project's files: {e}");
    }
    Ok(Server { process, note })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn github(owner: &str, repo: &str, branch: Option<&str>) -> Option<Source> {
        Some(Source::GitHub {
            owner: owner.into(),
            repo: repo.into(),
            branch: branch.map(Into::into),
        })
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("linblox_rojo_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn paths_in(projects_dir: &Path) -> AppPaths {
        let mut paths = AppPaths::resolve().unwrap();
        paths.projects_dir = projects_dir.to_path_buf();
        paths
    }

    #[test]
    fn understands_the_links_people_copy_from_github() {
        for link in [
            "https://github.com/someone/my-game",
            "https://github.com/someone/my-game/",
            "https://github.com/someone/my-game.git",
            "http://www.github.com/someone/my-game?tab=readme-ov-file#install",
            "github.com/someone/my-game",
            "git@github.com:someone/my-game.git",
            "  https://github.com/someone/my-game \n",
        ] {
            assert_eq!(
                Source::parse(link),
                github("someone", "my-game", None),
                "{link}"
            );
        }
        assert_eq!(
            Source::parse("https://github.com/someone/my-game/tree/feat/new-map"),
            github("someone", "my-game", Some("feat/new-map"))
        );
    }

    #[test]
    fn refuses_links_that_are_not_a_repository() {
        for link in [
            "",
            "https://github.com/someone",
            "https://github.com/someone/..",
            "https://github.com/--upload-pack=x/repo",
            "https://github.com/some one/repo",
            "https://github.com/someone/repo/tree/--force",
            "https://github.com.evil.example/someone/repo",
            "https://example.com/someone/repo",
            "roblox-studio:1+launchmode:edit",
            "/nowhere/game.rbxl",
        ] {
            assert_eq!(Source::parse(link), None, "{link}");
        }
    }

    #[test]
    fn a_folder_opens_through_its_project_file() {
        let dir = temp_dir("folder");
        assert_eq!(Source::parse(dir.to_str().unwrap()), None);

        fs::write(dir.join("zeta.project.json"), "{}").unwrap();
        let only = dir.join("zeta.project.json");
        assert_eq!(find_project_file(&dir), Some(only.clone()));
        assert_eq!(
            Source::parse(only.to_str().unwrap()),
            Some(Source::Local(only))
        );

        let main = dir.join("default.project.json");
        fs::write(&main, "{}").unwrap();
        assert_eq!(
            Source::parse(dir.to_str().unwrap()),
            Some(Source::Local(main))
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn our_own_generated_projects_are_not_rojo_projects() {
        let dir = temp_dir("own");
        fs::write(dir.join("linblox.project.json"), "{}").unwrap();
        assert_eq!(find_project_file(&dir), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn repositories_with_the_same_name_do_not_share_a_folder() {
        let projects = temp_dir("same_name");
        let paths = paths_in(&projects);
        let mine = github("me", "game", None).unwrap();
        let theirs = github("them", "game", None).unwrap();
        assert_eq!(mine.folder(&paths), projects.join("me").join("game"));
        assert_ne!(mine.folder(&paths), theirs.folder(&paths));
        assert_ne!(mine.place_file(&paths), theirs.place_file(&paths));
        fs::remove_dir_all(projects).unwrap();
    }

    #[test]
    fn the_place_is_kept_out_of_the_repository() {
        let projects = temp_dir("place");
        let paths = paths_in(&projects);
        let source = github("me", "game", None).unwrap();
        assert!(!source.place_file(&paths).starts_with(source.folder(&paths)));

        let local = Source::Local(projects.join("local").join("default.project.json"));
        assert!(!local.place_file(&paths).starts_with(projects.join("local")));
        fs::remove_dir_all(projects).unwrap();
    }

    #[test]
    fn a_plugin_the_user_installed_is_respected() {
        let dir = temp_dir("plugin");
        let plugins = dir.join("Roblox").join("Plugins");
        fs::create_dir_all(&plugins).unwrap();
        let dirs = [plugins.clone()];
        fs::write(plugins.join("LinbloxRojo-7.0.0.rbxm"), "").unwrap();
        assert!(!has_own_plugin(&dir, &dirs));

        fs::write(plugins.join("RojoManagedPlugin.rbxm"), "").unwrap();
        assert!(has_own_plugin(&dir, &dirs));

        fs::remove_file(plugins.join("RojoManagedPlugin.rbxm")).unwrap();
        fs::create_dir_all(
            dir.join("Roblox/123/InstalledPlugins")
                .join(STORE_PLUGIN_ID),
        )
        .unwrap();
        assert!(has_own_plugin(&dir, &dirs));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn updating_a_project_never_touches_unsaved_work() {
        let dir = temp_dir("git");
        let run = |cwd: &Path, args: &[&str]| {
            let done = git()
                .current_dir(cwd)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .output()
                .unwrap();
            assert!(done.status.success(), "{args:?}: {done:?}");
        };
        let origin = dir.join("origin");
        fs::create_dir(&origin).unwrap();
        run(&origin, &["init", "-q", "-b", "main"]);
        fs::write(origin.join("a.luau"), "one").unwrap();
        run(&origin, &["add", "."]);
        run(&origin, &["commit", "-qm", "one"]);

        let copy = dir.join("owner").join("copy");
        let url = origin.to_str().unwrap();
        download_or_update(url, None, &copy).unwrap();
        assert_eq!(fs::read_to_string(copy.join("a.luau")).unwrap(), "one");

        fs::write(origin.join("a.luau"), "two").unwrap();
        run(&origin, &["commit", "-qam", "two"]);
        download_or_update(url, None, &copy).unwrap();
        assert_eq!(fs::read_to_string(copy.join("a.luau")).unwrap(), "two");

        fs::write(copy.join("a.luau"), "my own edit").unwrap();
        fs::write(origin.join("a.luau"), "three").unwrap();
        run(&origin, &["commit", "-qam", "three"]);
        download_or_update(url, None, &copy).unwrap();
        assert_eq!(
            fs::read_to_string(copy.join("a.luau")).unwrap(),
            "my own edit"
        );

        let missing = dir.join("missing");
        let error = download_or_update(missing.to_str().unwrap(), None, &dir.join("x/y"));
        assert!(format!("{:#}", error.unwrap_err()).contains("Check the link"));
        fs::remove_dir_all(dir).unwrap();
    }
}
