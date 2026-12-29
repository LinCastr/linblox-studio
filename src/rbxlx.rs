use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GameBlueprint {
    pub name: String,
    pub description: String,
    pub gravity: f32,
    pub lighting: LightingSpec,
    pub parts: Vec<PartSpec>,
    pub models: Vec<ModelSpec>,
    pub remotes: Vec<String>,
    pub server_scripts: Vec<ScriptSpec>,
    pub client_scripts: Vec<ScriptSpec>,
    pub shared_modules: Vec<ScriptSpec>,
    pub starter_tools: Vec<ToolSpec>,
    pub hud_labels: Vec<HudLabelSpec>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelSpec {
    pub name: String,
    pub parts: Vec<PartSpec>,
    pub scripts: Vec<ScriptSpec>,
}

impl Default for GameBlueprint {
    fn default() -> Self {
        Self {
            name: "Linblox Experience".to_string(),
            description: "Created on Linux with Linblox Studio AI".to_string(),
            gravity: 196.2,
            lighting: LightingSpec::default(),
            parts: vec![
                PartSpec {
                    name: "Baseplate".into(),
                    class_name: "Part".into(),
                    shape: "Block".into(),
                    position: [0.0, -4.0, 0.0],
                    rotation_deg: [0.0, 0.0, 0.0],
                    size: [256.0, 8.0, 256.0],
                    color: [65, 72, 84],
                    material: "SmoothPlastic".into(),
                    anchored: true,
                    can_collide: true,
                    transparency: 0.0,
                    light_brightness: None,
                    script_source: None,
                },
                PartSpec {
                    name: "SpawnLocation".into(),
                    class_name: "SpawnLocation".into(),
                    shape: "Block".into(),
                    position: [0.0, 0.5, 0.0],
                    rotation_deg: [0.0, 0.0, 0.0],
                    size: [12.0, 1.0, 12.0],
                    color: [0, 162, 255],
                    material: "Neon".into(),
                    anchored: true,
                    can_collide: true,
                    transparency: 0.0,
                    light_brightness: Some(1.5),
                    script_source: None,
                },
            ],
            models: Vec::new(),
            remotes: Vec::new(),
            server_scripts: Vec::new(),
            client_scripts: Vec::new(),
            shared_modules: Vec::new(),
            starter_tools: Vec::new(),
            hud_labels: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LightingSpec {
    pub brightness: f32,
    pub clock_time: f32,
    pub ambient: [u8; 3],
    pub outdoor_ambient: [u8; 3],
}

impl Default for LightingSpec {
    fn default() -> Self {
        Self {
            brightness: 2.2,
            clock_time: 14.5,
            ambient: [70, 75, 90],
            outdoor_ambient: [128, 135, 150],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PartSpec {
    pub name: String,
    /// `"Part"`, `"SpawnLocation"`, `"WedgePart"`, or `"TrussPart"`
    pub class_name: String,
    /// `"Block"`, `"Ball"`, `"Cylinder"`, `"Wedge"`
    pub shape: String,
    pub position: [f32; 3],
    pub rotation_deg: [f32; 3],
    pub size: [f32; 3],
    pub color: [u8; 3],
    pub material: String,
    pub anchored: bool,
    pub can_collide: bool,
    pub transparency: f32,
    pub light_brightness: Option<f32>,
    pub script_source: Option<String>,
}

impl Default for PartSpec {
    fn default() -> Self {
        Self {
            name: "Part".into(),
            class_name: "Part".into(),
            shape: "Block".into(),
            position: [0.0, 2.0, 0.0],
            rotation_deg: [0.0, 0.0, 0.0],
            size: [4.0, 1.0, 4.0],
            color: [163, 162, 165],
            material: "SmoothPlastic".into(),
            anchored: true,
            can_collide: true,
            transparency: 0.0,
            light_brightness: None,
            script_source: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptSpec {
    pub name: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub handle_size: [f32; 3],
    pub handle_color: [u8; 3],
    pub server_script: Option<String>,
    pub client_script: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HudLabelSpec {
    pub name: String,
    pub text: String,
    pub position_scale: [f32; 2],
    pub size_offset: [i32; 2],
    pub bg_color: [u8; 3],
    pub text_color: [u8; 3],
}

/// Ensures basic safety invariants so AI-generated blueprints always spawn a playable world.
impl GameBlueprint {
    pub fn sanitize(&mut self) {
        if self.name.trim().is_empty() {
            self.name = "Linblox AI Game".to_string();
        }
        if self.gravity <= 5.0 || self.gravity > 1000.0 {
            self.gravity = 196.2;
        }
        let has_spawn = self
            .parts
            .iter()
            .any(|p| p.class_name.eq_ignore_ascii_case("SpawnLocation"));
        if !has_spawn {
            self.parts.insert(
                0,
                PartSpec {
                    name: "SpawnLocation".into(),
                    class_name: "SpawnLocation".into(),
                    shape: "Block".into(),
                    position: [0.0, 1.0, 0.0],
                    rotation_deg: [0.0, 0.0, 0.0],
                    size: [10.0, 1.0, 10.0],
                    color: [0, 170, 255],
                    material: "Neon".into(),
                    anchored: true,
                    can_collide: true,
                    transparency: 0.0,
                    light_brightness: Some(1.2),
                    script_source: None,
                },
            );
        }
        for p in &mut self.parts {
            for s in &mut p.size {
                if *s < 0.2 {
                    *s = 1.0;
                }
            }
            p.transparency = p.transparency.clamp(0.0, 1.0);
        }
    }

    /// Compiles this `GameBlueprint` into a complete Roblox Studio XML v4 `.rbxlx` document.
    pub fn to_rbxlx_xml(&self) -> String {
        let mut ref_id = 1000usize;
        let mut next_ref = || {
            ref_id += 1;
            format!("RBX{ref_id:06}")
        };

        let mut xml = String::with_capacity(32 * 1024);
        xml.push_str(
            r#"<roblox xmlns:xmime="http://www.w3.org/2005/05/xmlmime" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="http://www.roblox.com/roblox.xsd" version="4">"#,
        );
        xml.push('\n');
        xml.push_str("  <External>null</External>\n  <External>nil</External>\n");

        // 1. Workspace
        xml.push_str(&format!(
            "  <Item class=\"Workspace\" referent=\"{}\">\n    <Properties>\n      <string name=\"Name\">Workspace</string>\n      <float name=\"Gravity\">{:.2}</float>\n    </Properties>\n",
            next_ref(),
            self.gravity
        ));
        for part in &self.parts {
            append_part_xml(&mut xml, part, &mut next_ref, 4);
        }
        for model in &self.models {
            xml.push_str(&format!(
                "    <Item class=\"Model\" referent=\"{}\">\n      <Properties>\n        <string name=\"Name\">{}</string>\n      </Properties>\n",
                next_ref(),
                escape_xml(&model.name)
            ));
            for part in &model.parts {
                append_part_xml(&mut xml, part, &mut next_ref, 6);
            }
            for sc in &model.scripts {
                append_script_xml(&mut xml, "Script", &sc.name, &sc.source, &mut next_ref, 6);
            }
            xml.push_str("    </Item>\n");
        }
        xml.push_str("  </Item>\n");

        // 2. Lighting
        let amb = rgb_to_float(self.lighting.ambient);
        let out_amb = rgb_to_float(self.lighting.outdoor_ambient);
        xml.push_str(&format!(
            concat!(
                "  <Item class=\"Lighting\" referent=\"{r}\">\n",
                "    <Properties>\n",
                "      <string name=\"Name\">Lighting</string>\n",
                "      <token name=\"Technology\">3</token>\n", // ShadowMap
                "      <float name=\"Brightness\">{b:.2}</float>\n",
                "      <float name=\"ClockTime\">{ct:.2}</float>\n",
                "      <Color3 name=\"Ambient\"><R>{ar:.4}</R><G>{ag:.4}</G><B>{ab:.4}</B></Color3>\n",
                "      <Color3 name=\"OutdoorAmbient\"><R>{or:.4}</R><G>{og:.4}</G><B>{ob:.4}</B></Color3>\n",
                "    </Properties>\n",
                "  </Item>\n"
            ),
            r = next_ref(),
            b = self.lighting.brightness,
            ct = self.lighting.clock_time,
            ar = amb[0],
            ag = amb[1],
            ab = amb[2],
            or = out_amb[0],
            og = out_amb[1],
            ob = out_amb[2],
        ));

        // 3. HttpService (enabled so Linblox AI Plugin & game scripts can reach localhost/APIs)
        xml.push_str(&format!(
            "  <Item class=\"HttpService\" referent=\"{}\">\n    <Properties>\n      <string name=\"Name\">HttpService</string>\n      <bool name=\"HttpEnabled\">true</bool>\n    </Properties>\n  </Item>\n",
            next_ref()
        ));

        // 4. ReplicatedStorage (RemoteEvents + Shared ModuleScripts)
        xml.push_str(&format!(
            "  <Item class=\"ReplicatedStorage\" referent=\"{}\">\n    <Properties>\n      <string name=\"Name\">ReplicatedStorage</string>\n    </Properties>\n",
            next_ref()
        ));
        for rem in &self.remotes {
            xml.push_str(&format!(
                "    <Item class=\"RemoteEvent\" referent=\"{}\">\n      <Properties>\n        <string name=\"Name\">{}</string>\n      </Properties>\n    </Item>\n",
                next_ref(),
                escape_xml(rem)
            ));
        }
        for m in &self.shared_modules {
            append_script_xml(
                &mut xml,
                "ModuleScript",
                &m.name,
                &m.source,
                &mut next_ref,
                4,
            );
        }
        xml.push_str("  </Item>\n");

        // 5. ServerScriptService
        xml.push_str(&format!(
            "  <Item class=\"ServerScriptService\" referent=\"{}\">\n    <Properties>\n      <string name=\"Name\">ServerScriptService</string>\n    </Properties>\n",
            next_ref()
        ));
        for s in &self.server_scripts {
            append_script_xml(&mut xml, "Script", &s.name, &s.source, &mut next_ref, 4);
        }
        xml.push_str("  </Item>\n");

        // 6. StarterGui (HUD ScreenGui + Labels)
        xml.push_str(&format!(
            "  <Item class=\"StarterGui\" referent=\"{}\">\n    <Properties>\n      <string name=\"Name\">StarterGui</string>\n    </Properties>\n",
            next_ref()
        ));
        if !self.hud_labels.is_empty() {
            xml.push_str(&format!(
                "    <Item class=\"ScreenGui\" referent=\"{}\">\n      <Properties>\n        <string name=\"Name\">LinbloxHUD</string>\n        <bool name=\"ResetOnSpawn\">false</bool>\n      </Properties>\n",
                next_ref()
            ));
            for lbl in &self.hud_labels {
                let bg = rgb_to_float(lbl.bg_color);
                let fg = rgb_to_float(lbl.text_color);
                xml.push_str(&format!(
                    concat!(
                        "      <Item class=\"TextLabel\" referent=\"{r}\">\n",
                        "        <Properties>\n",
                        "          <string name=\"Name\">{name}</string>\n",
                        "          <string name=\"Text\">{text}</string>\n",
                        "          <float name=\"TextSize\">20</float>\n",
                        "          <token name=\"Font\">19</token>\n",
                        "          <float name=\"BackgroundTransparency\">0.25</float>\n",
                        "          <Color3 name=\"BackgroundColor3\"><R>{br:.4}</R><G>{bg:.4}</G><B>{bb:.4}</B></Color3>\n",
                        "          <Color3 name=\"TextColor3\"><R>{fr:.4}</R><G>{fg:.4}</G><B>{fb:.4}</B></Color3>\n",
                        "          <UDim2 name=\"Position\"><XS>{px:.3}</XS><XO>12</XO><YS>{py:.3}</YS><YO>12</YO></UDim2>\n",
                        "          <UDim2 name=\"Size\"><XS>0</XS><XO>{sx}</XO><YS>0</YS><YO>{sy}</YO></UDim2>\n",
                        "        </Properties>\n",
                        "      </Item>\n"
                    ),
                    r = next_ref(),
                    name = escape_xml(&lbl.name),
                    text = escape_xml(&lbl.text),
                    br = bg[0],
                    bg = bg[1],
                    bb = bg[2],
                    fr = fg[0],
                    fg = fg[1],
                    fb = fg[2],
                    px = lbl.position_scale[0],
                    py = lbl.position_scale[1],
                    sx = lbl.size_offset[0].max(120),
                    sy = lbl.size_offset[1].max(36),
                ));
            }
            xml.push_str("    </Item>\n");
        }
        xml.push_str("  </Item>\n");

        // 7. StarterPack (Tools)
        xml.push_str(&format!(
            "  <Item class=\"StarterPack\" referent=\"{}\">\n    <Properties>\n      <string name=\"Name\">StarterPack</string>\n    </Properties>\n",
            next_ref()
        ));
        for tool in &self.starter_tools {
            xml.push_str(&format!(
                "    <Item class=\"Tool\" referent=\"{}\">\n      <Properties>\n        <string name=\"Name\">{}</string>\n        <bool name=\"RequiresHandle\">true</bool>\n      </Properties>\n",
                next_ref(),
                escape_xml(&tool.name)
            ));
            let handle = PartSpec {
                name: "Handle".into(),
                class_name: "Part".into(),
                shape: "Block".into(),
                position: [0.0, 4.0, 0.0],
                rotation_deg: [0.0, 0.0, 0.0],
                size: tool.handle_size,
                color: tool.handle_color,
                material: "Neon".into(),
                anchored: false,
                can_collide: false,
                transparency: 0.0,
                light_brightness: None,
                script_source: None,
            };
            append_part_xml(&mut xml, &handle, &mut next_ref, 6);
            if let Some(srv) = &tool.server_script {
                append_script_xml(&mut xml, "Script", "ToolServer", srv, &mut next_ref, 6);
            }
            if let Some(cli) = &tool.client_script {
                append_script_xml(&mut xml, "LocalScript", "ToolClient", cli, &mut next_ref, 6);
            }
            xml.push_str("    </Item>\n");
        }
        xml.push_str("  </Item>\n");

        // 8. StarterPlayer -> StarterPlayerScripts
        xml.push_str(&format!(
            "  <Item class=\"StarterPlayer\" referent=\"{}\">\n    <Properties>\n      <string name=\"Name\">StarterPlayer</string>\n    </Properties>\n",
            next_ref()
        ));
        xml.push_str(&format!(
            "    <Item class=\"StarterPlayerScripts\" referent=\"{}\">\n      <Properties>\n        <string name=\"Name\">StarterPlayerScripts</string>\n      </Properties>\n",
            next_ref()
        ));
        for c in &self.client_scripts {
            append_script_xml(
                &mut xml,
                "LocalScript",
                &c.name,
                &c.source,
                &mut next_ref,
                6,
            );
        }
        xml.push_str("    </Item>\n  </Item>\n");

        xml.push_str("</roblox>\n");
        xml
    }
}

fn append_part_xml<F: FnMut() -> String>(
    xml: &mut String,
    part: &PartSpec,
    next_ref: &mut F,
    indent: usize,
) {
    let pad = " ".repeat(indent);
    let class = cls_safe(&part.class_name);
    let shape_token = match part.shape.to_ascii_lowercase().as_str() {
        "ball" | "sphere" => 0,
        "cylinder" => 2,
        "wedge" => 3,
        _ => 1,
    };
    let mat_token = material_to_token(&part.material);
    let color_u32 = 0xFF00_0000u32
        | ((part.color[0] as u32) << 16)
        | ((part.color[1] as u32) << 8)
        | (part.color[2] as u32);
    let rot = euler_deg_to_matrix(part.rotation_deg);

    xml.push_str(&format!(
        concat!(
            "{pad}<Item class=\"{cls}\" referent=\"{r}\">\n",
            "{pad}  <Properties>\n",
            "{pad}    <string name=\"Name\">{name}</string>\n",
            "{pad}    <bool name=\"Anchored\">{anc}</bool>\n",
            "{pad}    <bool name=\"CanCollide\">{col}</bool>\n",
            "{pad}    <float name=\"Transparency\">{tr:.2}</float>\n",
            "{pad}    <token name=\"Material\">{mat}</token>\n",
            "{pad}    <token name=\"TopSurface\">0</token>\n",
            "{pad}    <token name=\"BottomSurface\">0</token>\n",
            "{pad}    <Color3uint8 name=\"Color3uint8\">{cu}</Color3uint8>\n",
            "{pad}    <Vector3 name=\"size\"><X>{sx:.2}</X><Y>{sy:.2}</Y><Z>{sz:.2}</Z></Vector3>\n",
            "{pad}    <CoordinateFrame name=\"CFrame\"><X>{px:.2}</X><Y>{py:.2}</Y><Z>{pz:.2}</Z>",
            "<R00>{r00:.4}</R00><R01>{r01:.4}</R01><R02>{r02:.4}</R02>",
            "<R10>{r10:.4}</R10><R11>{r11:.4}</R11><R12>{r12:.4}</R12>",
            "<R20>{r20:.4}</R20><R21>{r21:.4}</R21><R22>{r22:.4}</R22></CoordinateFrame>\n",
        ),
        pad = pad,
        cls = cls_safe(class),
        r = next_ref(),
        name = escape_xml(&part.name),
        anc = part.anchored,
        col = part.can_collide,
        tr = part.transparency,
        mat = mat_token,
        cu = color_u32,
        sx = part.size[0],
        sy = part.size[1],
        sz = part.size[2],
        px = part.position[0],
        py = part.position[1],
        pz = part.position[2],
        r00 = rot[0],
        r01 = rot[1],
        r02 = rot[2],
        r10 = rot[3],
        r11 = rot[4],
        r12 = rot[5],
        r20 = rot[6],
        r21 = rot[7],
        r22 = rot[8],
    ));

    if class == "Part" {
        xml.push_str(&format!(
            "{pad}    <token name=\"shape\">{shape_token}</token>\n"
        ));
    }
    if class == "SpawnLocation" {
        xml.push_str(&format!(
            "{pad}    <bool name=\"Neutral\">true</bool>\n{pad}    <int name=\"Duration\">0</int>\n"
        ));
    }
    if class == "VehicleSeat" {
        xml.push_str(&format!(
            "{pad}    <float name=\"MaxSpeed\">65</float>\n{pad}    <float name=\"Torque\">20000</float>\n{pad}    <float name=\"TurnSpeed\">1.8</float>\n"
        ));
    }
    xml.push_str(&format!("{pad}  </Properties>\n"));

    if let Some(b) = part.light_brightness {
        let c = rgb_to_float(part.color);
        xml.push_str(&format!(
            concat!(
                "{pad}  <Item class=\"PointLight\" referent=\"{r}\">\n",
                "{pad}    <Properties>\n",
                "{pad}      <float name=\"Brightness\">{b:.2}</float>\n",
                "{pad}      <float name=\"Range\">24</float>\n",
                "{pad}      <Color3 name=\"Color\"><R>{cr:.4}</R><G>{cg:.4}</G><B>{cb:.4}</B></Color3>\n",
                "{pad}    </Properties>\n",
                "{pad}  </Item>\n"
            ),
            pad = pad,
            r = next_ref(),
            b = b,
            cr = c[0],
            cg = c[1],
            cb = c[2],
        ));
    }

    if let Some(src) = &part.script_source {
        if !src.trim().is_empty() {
            append_script_xml(xml, "Script", "PartBehavior", src, next_ref, indent + 2);
        }
    }

    xml.push_str(&format!("{pad}</Item>\n"));
}

fn cls_safe(c: &str) -> &str {
    match c {
        "SpawnLocation" | "WedgePart" | "TrussPart" | "VehicleSeat" | "Seat" => c,
        _ => "Part",
    }
}

fn append_script_xml<F: FnMut() -> String>(
    xml: &mut String,
    class_name: &str,
    name: &str,
    source: &str,
    next_ref: &mut F,
    indent: usize,
) {
    let pad = " ".repeat(indent);
    // Avoid `]]>` breaking CDATA sections
    let safe_src = source.replace("]]>", "]] >");
    xml.push_str(&format!(
        concat!(
            "{pad}<Item class=\"{cls}\" referent=\"{r}\">\n",
            "{pad}  <Properties>\n",
            "{pad}    <string name=\"Name\">{name}</string>\n",
            "{pad}    <ProtectedString name=\"Source\"><![CDATA[{src}]]></ProtectedString>\n",
            "{pad}  </Properties>\n",
            "{pad}</Item>\n"
        ),
        pad = pad,
        cls = class_name,
        r = next_ref(),
        name = escape_xml(name),
        src = safe_src,
    ));
}

fn material_to_token(mat: &str) -> u32 {
    match mat.to_ascii_lowercase().as_str() {
        "plastic" => 256,
        "smoothplastic" => 272,
        "neon" => 288,
        "wood" => 512,
        "woodplanks" => 528,
        "marble" => 784,
        "slate" => 800,
        "concrete" => 816,
        "granite" => 832,
        "brick" => 848,
        "metal" => 1088,
        "diamondplate" => 1056,
        "grass" => 1280,
        "sand" => 1296,
        "ice" => 1536,
        "glass" => 1568,
        "forcefield" => 1584,
        _ => 272,
    }
}

fn rgb_to_float(c: [u8; 3]) -> [f32; 3] {
    [
        c[0] as f32 / 255.0,
        c[1] as f32 / 255.0,
        c[2] as f32 / 255.0,
    ]
}

fn euler_deg_to_matrix(deg: [f32; 3]) -> [f32; 9] {
    let rx = deg[0].to_radians();
    let ry = deg[1].to_radians();
    let rz = deg[2].to_radians();
    let (sx, cx) = rx.sin_cos();
    let (sy, cy) = ry.sin_cos();
    let (sz, cz) = rz.sin_cos();

    [
        cy * cz,
        -cy * sz,
        sy,
        sx * sy * cz + cx * sz,
        -sx * sy * sz + cx * cz,
        -sx * cy,
        -cx * sy * cz + sx * sz,
        cx * sy * sz + sx * cz,
        cx * cy,
    ]
}

pub fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

pub fn slugify(name: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "linblox-game".to_string()
    } else {
        trimmed
    }
}

#[derive(Debug, Clone)]
pub struct SavedProject {
    pub project_dir: PathBuf,
    pub rbxlx_path: PathBuf,
    pub manifest_path: PathBuf,
}

/// Writes a full Linux-editable AI Roblox project (`linblox.project.json`, `src/{server,client,shared}/*.luau`,
/// `AGENTS.md` for AI coding editors, and the compiled `<slug>.rbxlx` place file).
pub fn write_project_to_disk(
    base_dir: &Path,
    blueprint: &mut GameBlueprint,
) -> Result<SavedProject> {
    blueprint.sanitize();
    let slug = slugify(&blueprint.name);
    let project_dir = base_dir.join(&slug);
    let src_server = project_dir.join("src").join("server");
    let src_client = project_dir.join("src").join("client");
    let src_shared = project_dir.join("src").join("shared");

    fs::create_dir_all(&src_server)?;
    fs::create_dir_all(&src_client)?;
    fs::create_dir_all(&src_shared)?;

    for s in &blueprint.server_scripts {
        let fname = format!("{}.server.luau", safe_script_filename(&s.name));
        fs::write(src_server.join(fname), &s.source)?;
    }
    for c in &blueprint.client_scripts {
        let fname = format!("{}.client.luau", safe_script_filename(&c.name));
        fs::write(src_client.join(fname), &c.source)?;
    }
    for m in &blueprint.shared_modules {
        let fname = format!("{}.luau", safe_script_filename(&m.name));
        fs::write(src_shared.join(fname), &m.source)?;
    }

    let manifest_path = project_dir.join("linblox.project.json");
    fs::write(&manifest_path, serde_json::to_string_pretty(blueprint)?)?;

    let rbxlx_path = project_dir.join(format!("{slug}.rbxlx"));
    fs::write(&rbxlx_path, blueprint.to_rbxlx_xml())?;

    let agents_md = format!(
        concat!(
            "# {title} — Linblox AI Roblox Project\n\n",
            "{desc}\n\n",
            "## Project Structure\n",
            "- `linblox.project.json`: 3D Workspace parts, lighting, remotes, starter tools, and HUD layout.\n",
            "- `src/server/*.server.luau`: Server scripts synced into `ServerScriptService`.\n",
            "- `src/client/*.client.luau`: Client scripts synced into `StarterPlayer.StarterPlayerScripts`.\n",
            "- `src/shared/*.luau`: Shared modules synced into `ReplicatedStorage`.\n",
            "- `{slug}.rbxlx`: Compiled Roblox Studio place file.\n\n",
            "## Direct Roblox Studio Control via MCP (Recommended for AI Agents)\n",
            "Linblox Studio ships a native Model Context Protocol (MCP) server (`linblox-studio mcp`) with 28 tools for live Studio editing:\n",
            "- Inspect & search: `studio_status`, `get_tree`, `get_instance`, `find_instances`, `search_scripts`, `read_script`\n",
            "- Edit & build: `patch_script`, `write_script`, `create_instance`, `set_properties`, `clone_instance`, `move_instance`, `delete_instance`, `set_lighting`, `run_luau`, `undo`, `redo`\n",
            "- Visual & runtime testing: `set_camera`, `studio_screenshot`, `clear_console_output`, `playtest_control`, `get_console_output`, `export_all_scripts`\n",
            "- Auto-register in detected AI agents: `linblox-studio mcp-config --install`\n\n",
            "## Rebuilding & Live Syncing to Roblox Studio\n",
            "After editing `.luau` scripts or `linblox.project.json` with an AI coding agent:\n",
            "```bash\n",
            "# Recompile {slug}.rbxlx from src/ and linblox.project.json:\n",
            "linblox-studio ai build \"{dir}\"\n\n",
            "# Launch directly in Roblox Studio on Linux:\n",
            "linblox-studio launch \"{rbxlx}\"\n",
            "```\n",
            "Inside Roblox Studio, open the **Linblox AI** toolbar plugin to live-sync `src/` changes or prompt new 3D scenes!\n"
        ),
        title = blueprint.name,
        desc = blueprint.description,
        slug = slug,
        dir = project_dir.display(),
        rbxlx = rbxlx_path.display(),
    );
    fs::write(project_dir.join("AGENTS.md"), agents_md)?;

    Ok(SavedProject {
        project_dir,
        rbxlx_path,
        manifest_path,
    })
}

/// Reloads `linblox.project.json` + merges any `.luau` edits made in `src/{server,client,shared}`
/// and recompiles `<slug>.rbxlx`.
pub fn rebuild_project_from_disk(project_dir: &Path) -> Result<(GameBlueprint, PathBuf)> {
    let manifest_path = project_dir.join("linblox.project.json");
    let raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("Missing {}", manifest_path.display()))?;
    let mut bp: GameBlueprint = serde_json::from_str(&raw)?;

    bp.server_scripts = read_luau_dir(&project_dir.join("src/server"), ".server.luau")?;
    bp.client_scripts = read_luau_dir(&project_dir.join("src/client"), ".client.luau")?;
    bp.shared_modules = read_luau_dir(&project_dir.join("src/shared"), ".luau")?;
    bp.sanitize();

    let updated_manifest = serde_json::to_string_pretty(&bp)?;
    if updated_manifest != raw {
        fs::write(&manifest_path, updated_manifest)?;
    }
    let slug = slugify(&bp.name);
    let rbxlx_path = project_dir.join(format!("{slug}.rbxlx"));
    fs::write(&rbxlx_path, bp.to_rbxlx_xml())?;

    Ok((bp, rbxlx_path))
}

fn read_luau_dir(dir: &Path, suffix: &str) -> Result<Vec<ScriptSpec>> {
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    let mut entries: Vec<_> = fs::read_dir(dir)?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let fname = entry.file_name().to_string_lossy().to_string();
        if !fname.ends_with(".luau") && !fname.ends_with(".lua") {
            continue;
        }
        let stem = fname
            .strip_suffix(suffix)
            .or_else(|| fname.strip_suffix(".luau"))
            .or_else(|| fname.strip_suffix(".lua"))
            .unwrap_or(&fname)
            .to_string();
        let source = fs::read_to_string(entry.path())?;
        out.push(ScriptSpec { name: stem, source });
    }
    Ok(out)
}

fn safe_script_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "Script".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_places_set_a_current_lighting_technology() {
        // Without it Studio opens a migration notice that blocks Play until it is dismissed.
        let xml = GameBlueprint::default().to_rbxlx_xml();
        assert!(xml.contains("<token name=\"Technology\">3</token>"));
    }

    #[test]
    fn generates_valid_rbxlx_xml_with_services_and_scripts() {
        let mut bp = GameBlueprint::default();
        bp.remotes.push("CoinCollected".into());
        bp.server_scripts.push(ScriptSpec {
            name: "MainServer".into(),
            source: "print('Hello from Linblox!')".into(),
        });
        bp.sanitize();
        let xml = bp.to_rbxlx_xml();
        assert!(xml.contains("<roblox "));
        assert!(xml.contains("<Item class=\"Workspace\""));
        assert!(xml.contains("<bool name=\"HttpEnabled\">true</bool>"));
        assert!(xml.contains("CoinCollected"));
        assert!(xml.contains("Hello from Linblox!"));
    }
}
