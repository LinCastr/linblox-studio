//! Sends a project's changes to GitHub and drafts update notes, for people who don't use git directly.

use crate::i18n::{mark, t, tf};
use crate::rojo::{find_gh, git, run_git};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// GitHub refuses files above 100 MB.
const MAX_FILE_BYTES: u64 = 95 * 1024 * 1024;

const FIRST_COMMIT: &str = "First version";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    New,
    Changed,
    Deleted,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub files: Vec<(Kind, String)>,
    /// Commits on this computer that GitHub does not have.
    pub unsent: usize,
    pub has_remote: bool,
}

fn run(folder: &Path, args: &[&str]) -> Result<String> {
    let output = run_git(git().arg("-C").arg(folder).args(args))?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The whole repository, even when the Rojo project is in a folder inside it.
fn root_of(folder: &Path) -> Option<PathBuf> {
    let root = run(folder, &["rev-parse", "--show-toplevel"]).ok()?;
    Some(PathBuf::from(root.trim_end_matches('\n')))
}

/// Nothing when the folder is not in a repository yet.
pub fn status(folder: &Path) -> Result<Option<Status>> {
    let Some(root) = root_of(folder) else {
        return Ok(None);
    };
    let list = run(
        &root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    let unsent = run(&root, &["rev-list", "--count", "@{upstream}..HEAD"])
        .or_else(|_| run(&root, &["rev-list", "--count", "HEAD"]))
        .ok()
        .and_then(|count| count.trim().parse().ok())
        .unwrap_or(0);
    let has_remote = run(&root, &["remote", "get-url", "origin"]).is_ok();
    Ok(Some(Status {
        files: parse_status(&list),
        unsent: if has_remote { unsent } else { 0 },
        has_remote,
    }))
}

fn parse_status(list: &str) -> Vec<(Kind, String)> {
    let mut files = Vec::new();
    let mut entries = list.split('\0').filter(|entry| entry.len() > 3);
    while let Some(entry) = entries.next() {
        let (code, path) = entry.split_at(3);
        if code.contains('R') || code.contains('C') {
            // The old name comes right after.
            if let (Some(old), true) = (entries.next(), code.contains('R')) {
                files.push((Kind::Deleted, old.to_string()));
            }
            files.push((Kind::New, path.to_string()));
            continue;
        }
        let kind = match code.trim() {
            "??" | "A" | "AM" => Kind::New,
            code if code.contains('D') => Kind::Deleted,
            _ => Kind::Changed,
        };
        files.push((kind, path.to_string()));
    }
    files
}

/// Names that usually hold passwords or keys, which must never reach GitHub.
fn looks_private(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let is_env = name == ".env" || (name.starts_with(".env.") && !name.ends_with("example"));
    is_env
        || name == "id_rsa"
        || name == "id_ed25519"
        || name.contains(".robloxsecurity")
        || [".pem", ".key", ".pfx", ".p12"]
            .iter()
            .any(|ext| name.ends_with(ext))
}

fn refuse_unsafe_files(root: &Path, files: &[(Kind, String)]) -> Result<()> {
    for (kind, path) in files {
        if *kind == Kind::New && looks_private(path) {
            bail!(tf(
                "{} may hold a password or key, so nothing was sent. Add it to .gitignore or delete it.",
                &[path]
            ));
        }
        let size = fs::metadata(root.join(path)).map_or(0, |file| file.len());
        if *kind != Kind::Deleted && size > MAX_FILE_BYTES {
            bail!(tf(
                "{} is too big for GitHub, so nothing was sent. Add it to .gitignore or delete it.",
                &[path]
            ));
        }
    }
    Ok(())
}

/// Who signs the commits. People who only signed in with `gh` get GitHub's private address.
fn identity(root: &Path) -> Result<Vec<String>> {
    let is_set = |key| run(root, &["config", key]).is_ok_and(|value| !value.trim().is_empty());
    if is_set("user.name") && is_set("user.email") {
        return Ok(Vec::new());
    }
    let missing = mark(
        "Git does not know who you are yet. Sign in to GitHub with \"gh auth login\" and try again",
    );
    let gh = find_gh().context(missing)?;
    let answer = Command::new(gh)
        .args(["api", "user"])
        .stdin(Stdio::null())
        .output()?;
    let user: Value = serde_json::from_slice(&answer.stdout).unwrap_or_default();
    let (Some(login), Some(id)) = (user["login"].as_str(), user["id"].as_u64()) else {
        bail!(missing);
    };
    Ok(vec![
        "-c".into(),
        format!("user.name={login}"),
        "-c".into(),
        format!("user.email={id}+{login}@users.noreply.github.com"),
    ])
}

fn commit_all(root: &Path, message: &str) -> Result<()> {
    let files = parse_status(&run(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?);
    if files.is_empty() {
        return Ok(());
    }
    if message.trim().is_empty() {
        bail!("Write in a few words what you changed");
    }
    refuse_unsafe_files(root, &files)?;
    let identity = identity(root)?;
    run(root, &["add", "--all"])?;
    let mut args: Vec<&str> = identity.iter().map(String::as_str).collect();
    args.extend(["commit", "--quiet", "-m", message.trim()]);
    run(root, &args)?;
    Ok(())
}

/// Commits everything, joins it with what others sent, and sends it.
pub fn send(folder: &Path, message: &str) -> Result<()> {
    let root = root_of(folder).context("This project is not on GitHub yet")?;
    let git_dir = PathBuf::from(run(&root, &["rev-parse", "--absolute-git-dir"])?.trim_end());
    let unfinished = [
        "rebase-merge",
        "rebase-apply",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
    ];
    if unfinished.iter().any(|name| git_dir.join(name).exists()) {
        bail!("Git is in the middle of joining changes in this project. Finish that first");
    }
    if run(&root, &["symbolic-ref", "--quiet", "HEAD"]).is_err() {
        bail!("This project is not on a branch. Choose one in git first");
    }
    commit_all(&root, message)?;
    run(&root, &["fetch", "--quiet", "origin"]).map_err(|e| {
        anyhow::anyhow!(tf(
            "Your changes are saved on this computer, but GitHub did not answer.\n\nDetails: {}",
            &[&e]
        ))
    })?;
    let behind = run(&root, &["rev-list", "--count", "HEAD..@{upstream}"]);
    if behind.is_ok_and(|count| count.trim() != "0") {
        join_with_others(&root)?;
    }
    run(&root, &["push", "--quiet", "--set-upstream", "origin", "HEAD"]).map_err(|e| {
        anyhow::anyhow!(tf(
            "Your changes are saved on this computer, but GitHub did not accept them. Check that you can write to this repository.\n\nDetails: {}",
            &[&e]
        ))
    })?;
    Ok(())
}

fn join_with_others(root: &Path) -> Result<()> {
    let identity = identity(root)?;
    let mut args: Vec<&str> = identity.iter().map(String::as_str).collect();
    args.extend(["rebase", "--quiet", "@{upstream}"]);
    let Err(e) = run(root, &args) else {
        return Ok(());
    };
    let both = run(root, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
    run(root, &["rebase", "--abort"]).context("Could not go back to your version")?;
    let both: Vec<&str> = both.lines().collect();
    if both.is_empty() {
        return Err(e);
    }
    bail!(tf(
        "Someone else changed the same lines, so nothing was sent. Your changes are saved on this computer. Files: {}",
        &[&both.join(", ")]
    ));
}

/// Creates a private repository in the user's GitHub account and sends the project to it.
pub fn publish(folder: &Path) -> Result<String> {
    let gh = find_gh().context(
        "To create a repository, install GitHub's tool \"gh\" and sign in with \"gh auth login\"",
    )?;
    if root_of(folder).is_none() {
        run(folder, &["init", "--quiet", "--initial-branch=main"])?;
    }
    let root = root_of(folder).context("Could not prepare the project for GitHub")?;
    if run(&root, &["remote", "get-url", "origin"]).is_ok() {
        bail!("This project is already on GitHub");
    }
    commit_all(&root, FIRST_COMMIT)?;
    let name = root.file_name().unwrap_or_default().to_string_lossy();
    let created = Command::new(gh)
        .args([
            "repo",
            "create",
            &name,
            "--private",
            "--remote=origin",
            "--push",
            "--source",
        ])
        .arg(&root)
        .stdin(Stdio::null())
        .output()
        .context("Could not run gh")?;
    if !created.status.success() {
        bail!(tf(
            "GitHub did not create the repository.\n\nDetails: {}",
            &[&String::from_utf8_lossy(&created.stderr).trim()]
        ));
    }
    let answer = String::from_utf8_lossy(&created.stdout);
    let link = answer.lines().find(|line| line.starts_with("https://"));
    Ok(link.unwrap_or(&name).to_string())
}

/// The first commit of a new project. Without a known author it waits for the first send.
pub fn start(folder: &Path) -> Result<()> {
    run(folder, &["init", "--quiet", "--initial-branch=main"])?;
    commit_all(folder, FIRST_COMMIT)
}

/// A text about what changed since the last tag, or in the last week when there are no tags.
pub fn update_notes(folder: &Path) -> Result<String> {
    let root = root_of(folder).context("This project has no history yet")?;
    let subjects = |args: &[&str]| {
        let mut all = vec!["log", "--no-merges", "--format=%s"];
        all.extend(args);
        run(&root, &all).unwrap_or_default()
    };
    let mut log = match run(&root, &["describe", "--tags", "--abbrev=0"]) {
        Ok(tag) => subjects(&[&format!("{}..HEAD", tag.trim())]),
        Err(_) => subjects(&["--since=7.days"]),
    };
    if log.trim().is_empty() {
        log = subjects(&["-10"]);
    }
    let notes = write_notes(&log);
    if notes.is_empty() {
        bail!("There are no changes to write about yet");
    }
    Ok(notes)
}

/// Commit titles sorted into what players care about. Work they can't see is left out.
fn write_notes(log: &str) -> String {
    let (mut new, mut fixed, mut changed) = (Vec::new(), Vec::new(), Vec::new());
    let nothing_to_tell = ["", FIRST_COMMIT, "Initial commit"];
    let subjects = log.lines().map(str::trim);
    for subject in subjects.filter(|line| !nothing_to_tell.contains(line)) {
        let (kind, text) = match subject.split_once(':') {
            Some((prefix, text)) if is_commit_kind(prefix) => {
                let kind = prefix.split(['(', '!']).next().unwrap_or_default();
                (kind.to_lowercase(), text.trim())
            }
            _ => (String::new(), subject),
        };
        let list = match kind.as_str() {
            "feat" => &mut new,
            "fix" => &mut fixed,
            "" | "perf" | "revert" => &mut changed,
            _ => continue,
        };
        let mut letters = text.chars();
        let first = letters.next().map(|c| c.to_uppercase().to_string());
        let line = format!("- {}{}", first.unwrap_or_default(), letters.as_str());
        if !list.contains(&line) {
            list.push(line);
        }
    }
    let sections = [
        (t("New"), new),
        (t("Changed"), changed),
        (t("Fixed"), fixed),
    ];
    sections
        .into_iter()
        .filter(|(_, lines)| !lines.is_empty())
        .map(|(title, lines)| format!("{title}\n{}", lines.join("\n")))
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn is_commit_kind(prefix: &str) -> bool {
    let kind = prefix.split(['(', '!']).next().unwrap_or_default();
    [
        "feat", "fix", "perf", "revert", "chore", "docs", "ci", "test", "build", "style",
        "refactor",
    ]
    .contains(&kind.to_lowercase().as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Repos(PathBuf);

    impl Repos {
        /// A shared repository with copies for two people.
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("linblox_git_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            run(&dir, &["init", "-q", "--bare", "-b", "main", "server"]).unwrap();
            let repos = Self(dir);
            run(&repos.0, &["clone", "-q", "server", "ana"]).unwrap();
            repos.sign("ana");
            run(&repos.path("ana"), &["checkout", "-q", "-b", "main"]).unwrap();
            repos.write("ana", "Main.luau", "one\ntwo\nthree\n");
            send(&repos.path("ana"), "start").unwrap();
            run(&repos.0, &["clone", "-q", "server", "bia"]).unwrap();
            repos.sign("bia");
            repos
        }

        fn sign(&self, who: &str) {
            run(&self.path(who), &["config", "user.name", who]).unwrap();
            run(
                &self.path(who),
                &["config", "user.email", "test@example.com"],
            )
            .unwrap();
            run(&self.path(who), &["config", "commit.gpgsign", "false"]).unwrap();
        }

        fn path(&self, who: &str) -> PathBuf {
            self.0.join(who)
        }

        fn write(&self, who: &str, file: &str, text: &str) {
            fs::write(self.path(who).join(file), text).unwrap();
        }

        fn read(&self, who: &str, file: &str) -> String {
            fs::read_to_string(self.path(who).join(file)).unwrap()
        }
    }

    impl Drop for Repos {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn changes_are_listed_and_then_sent() {
        let repos = Repos::new("send");
        repos.write("ana", "Coins com ação.luau", "x");
        repos.write("ana", "Main.luau", "one\n");
        let listed = status(&repos.path("ana")).unwrap().unwrap();
        assert_eq!(
            listed.files,
            [
                (Kind::Changed, "Main.luau".to_string()),
                (Kind::New, "Coins com ação.luau".to_string())
            ]
        );
        assert!(send(&repos.path("ana"), " ").is_err(), "needs a message");
        send(&repos.path("ana"), "coins").unwrap();
        let clean = status(&repos.path("ana")).unwrap().unwrap();
        assert_eq!(
            (clean.files.len(), clean.unsent, clean.has_remote),
            (0, 0, true)
        );
        assert_eq!(status(&repos.0).unwrap(), None, "not a repository");
    }

    #[test]
    fn work_from_two_people_is_joined() {
        let repos = Repos::new("join");
        repos.write("ana", "Shop.luau", "ana");
        send(&repos.path("ana"), "shop").unwrap();
        repos.write("bia", "Pets.luau", "bia");
        send(&repos.path("bia"), "pets").unwrap();
        assert_eq!(repos.read("bia", "Shop.luau"), "ana");
    }

    #[test]
    fn the_same_line_changed_twice_loses_nothing() {
        let repos = Repos::new("conflict");
        repos.write("ana", "Main.luau", "one\nANA\nthree\n");
        send(&repos.path("ana"), "ana").unwrap();
        repos.write("bia", "Main.luau", "one\nBIA\nthree\n");
        let error = send(&repos.path("bia"), "bia").unwrap_err().to_string();
        assert!(error.contains("Main.luau"), "{error}");
        assert_eq!(repos.read("bia", "Main.luau"), "one\nBIA\nthree\n");
        assert_eq!(status(&repos.path("bia")).unwrap().unwrap().unsent, 1);
    }

    #[test]
    fn keys_and_passwords_are_never_sent() {
        let repos = Repos::new("private");
        repos.write("ana", ".env", "TOKEN=1");
        assert!(send(&repos.path("ana"), "oops").is_err());
        assert_eq!(status(&repos.path("ana")).unwrap().unwrap().unsent, 0);
        assert!(!looks_private("src/Keyboard.luau") && !looks_private(".env.example"));
    }

    #[test]
    fn notes_keep_only_what_players_notice() {
        let notes = write_notes(
            "feat(shop): add pets\nfix: coins falling\nchore: bump\nnew map: volcano\nfix: coins falling\n",
        );
        assert_eq!(
            notes,
            "New\n- Add pets\n\nChanged\n- New map: volcano\n\nFixed\n- Coins falling"
        );
        assert_eq!(write_notes("chore: x\nFirst version\n"), "");
    }
}
