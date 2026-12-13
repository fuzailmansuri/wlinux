//! App manifests (`/etc/apps/<app>.toml`), grants, and the checks that a
//! package is a runnable wasm32-wasip1 command. Rules: docs/ARCHITECTURE.md.

use crate::fs::{is_under, normalize};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// `[a-z0-9-]+`; the module is `/bin/<name>.wasm`.
    pub name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub kind: Kind,
    /// `/bin` symlinks to the module.
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub launcher: bool,
    #[serde(default)]
    pub grants: Grants,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Gui,
    Tui,
    #[default]
    Cli,
}

// `fs` last: TOML writes arrays of tables after plain keys.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Grants {
    #[serde(default)]
    pub gfx: bool,
    #[serde(default)]
    pub proc: bool,
    #[serde(default)]
    pub system: bool,
    /// TCP connections to any host (lnx_net).
    #[serde(default)]
    pub net: bool,
    #[serde(default)]
    pub fs: Vec<FsGrant>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsGrant {
    pub path: String,
    pub mode: FsMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FsMode {
    Ro,
    Rw,
}

pub(crate) fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_command(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s != "."
        && s != ".."
        && !s.ends_with(".wasm")
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+-[".contains(&b))
}

/// Rule 1: "/", "/bin", "/etc" and "/usr" (and anything below them) are never
/// writable.
pub(crate) fn rw_allowed(path: &str) -> bool {
    path != "/" && !["/bin", "/etc", "/usr"].iter().any(|d| is_under(path, d))
}

fn grant_path(p: &str) -> Result<String, String> {
    if !p.starts_with('/') || p.contains('\0') || p.len() > 1024 {
        return Err(format!("grant path {p:?} must be an absolute path"));
    }
    if p.split('/').any(|c| c == "." || c == "..") {
        return Err(format!("grant path {p:?} may not contain . or .."));
    }
    Ok(normalize(p))
}

/// One entry per path, keeping the strongest mode.
fn dedupe(fs: Vec<FsGrant>) -> Vec<FsGrant> {
    let mut out: Vec<FsGrant> = Vec::new();
    for g in fs {
        match out.iter_mut().find(|o| o.path == g.path) {
            Some(o) => o.mode = o.mode.max(g.mode),
            None => out.push(g),
        }
    }
    out
}

impl Manifest {
    pub(crate) fn parse(text: &str) -> Result<Manifest, String> {
        toml::from_str::<Manifest>(text).map_err(|e| format!("bad manifest: {e}"))?.validated()
    }

    /// Rejects bad names, commands and paths; normalizes grant paths and
    /// downgrades forbidden rw grants to ro (rule 1).
    pub(crate) fn validated(mut self) -> Result<Manifest, String> {
        if !valid_name(&self.name) {
            return Err(format!("invalid app name {:?}: use 1-64 of [a-z0-9-]", self.name));
        }
        if self.commands.len() > 256 {
            return Err("too many commands".into());
        }
        if let Some(c) = self.commands.iter().find(|c| !valid_command(c)) {
            return Err(format!("invalid command name {c:?}"));
        }
        if let Some(i) = &self.icon {
            if i.is_empty() || i.contains('/') || i.starts_with('.') {
                return Err(format!("invalid icon file name {i:?}"));
            }
        }
        if self.grants.fs.len() > 64 {
            return Err("too many fs grants".into());
        }
        if self.title.is_empty() {
            self.title = self.name.clone();
        }
        let mut fs = Vec::new();
        for g in self.grants.fs {
            let path = grant_path(&g.path)?;
            let mode = if rw_allowed(&path) { g.mode } else { FsMode::Ro };
            fs.push(FsGrant { path, mode });
        }
        self.grants.fs = dedupe(fs);
        Ok(self)
    }
}

impl Grants {
    /// Rule 3: what a module without a manifest gets: /home/user rw and
    /// gfx (it only draws into its own windows); no proc, no system, no net.
    pub fn unknown_module() -> Grants {
        Grants {
            gfx: true,
            fs: vec![FsGrant { path: "/home/user".into(), mode: FsMode::Rw }],
            ..Grants::default()
        }
    }

    /// Every directory the process sees (its preopens), "/" first for system apps.
    pub(crate) fn view(&self) -> Vec<(String, FsMode)> {
        let mut v = Vec::new();
        if self.system {
            v.push(("/".to_string(), FsMode::Ro));
        }
        v.extend(self.fs.iter().map(|g| (g.path.clone(), g.mode)));
        v
    }

    /// Access to the normalized `path`. Like wasi-libc, the longest matching
    /// preopen decides.
    pub(crate) fn mode_for(&self, path: &str) -> Option<FsMode> {
        let (_, mode) = self
            .view()
            .into_iter()
            .filter(|(dir, _)| is_under(path, dir))
            .max_by_key(|(dir, _)| dir.len())?;
        Some(if rw_allowed(path) { mode } else { FsMode::Ro })
    }

    /// Rule 2: a child gets its own grants intersected with its parent's.
    pub(crate) fn intersect(&self, parent: &Grants) -> Grants {
        let pv = parent.view();
        let mut fs = Vec::new();
        for (c, cm) in self.view() {
            for (p, pm) in &pv {
                let path = if is_under(&c, p) {
                    c.clone()
                } else if is_under(p, &c) {
                    p.clone()
                } else {
                    continue;
                };
                fs.push(FsGrant { path, mode: cm.min(*pm) });
            }
        }
        let system = self.system && parent.system;
        let mut fs = dedupe(fs);
        if system {
            fs.retain(|g| g.path != "/");
        }
        Grants {
            gfx: self.gfx && parent.gfx,
            proc: self.proc && parent.proc,
            system,
            net: self.net && parent.net,
            fs,
        }
    }
}

pub(crate) struct ModuleInfo {
    pub imports_gfx: bool,
    /// The embedded `wlinux.manifest` section, parsed.
    pub manifest: Option<Result<Manifest, String>>,
}

pub(crate) const MANIFEST_SECTION: &str = "wlinux.manifest";

/// Checks that `wasm` is a wasm32-wasip1 command module (not a component,
/// not a library) that imports only what wlinux provides.
pub(crate) fn check_module(wasm: &[u8]) -> Result<ModuleInfo, String> {
    use wasmparser::{ExternalKind, Parser, Payload};
    if Parser::is_component(wasm) {
        return Err("this is a WebAssembly component (WASI preview 2); wlinux runs \
                    wasm32-wasip1 command modules only"
            .into());
    }
    if !Parser::is_core_wasm(wasm) {
        return Err("not a WebAssembly module".into());
    }
    let bad = |e: wasmparser::BinaryReaderError| format!("invalid WebAssembly module: {e}");
    let (mut start, mut memory, mut imports_gfx, mut manifest) = (false, false, false, None);
    for payload in Parser::new(0).parse_all(wasm) {
        match payload.map_err(bad)? {
            Payload::ImportSection(r) => {
                for import in r.into_imports() {
                    match import.map_err(bad)?.module {
                        "wasi_snapshot_preview1" | "lnx_proc" | "lnx_tty" | "lnx_net" => {}
                        "lnx_gfx" => imports_gfx = true,
                        m => {
                            return Err(format!(
                                "imports from unknown module {m:?}: not a wasm32-wasip1 command"
                            ));
                        }
                    }
                }
            }
            Payload::ExportSection(r) => {
                for export in r {
                    let e = export.map_err(bad)?;
                    match (e.name, e.kind) {
                        ("_start", ExternalKind::Func) => start = true,
                        ("memory", ExternalKind::Memory) => memory = true,
                        _ => {}
                    }
                }
            }
            Payload::CustomSection(r) if r.name() == MANIFEST_SECTION => {
                manifest = Some(
                    std::str::from_utf8(r.data())
                        .map_err(|_| "the wlinux.manifest section is not UTF-8".to_string())
                        .and_then(Manifest::parse),
                );
            }
            _ => {}
        }
    }
    if !start {
        return Err("no _start export: this is a library or reactor, not a wasm32-wasip1 command".into());
    }
    if !memory {
        return Err("the module does not export its memory".into());
    }
    Ok(ModuleInfo { imports_gfx, manifest })
}

/// What `inspect_package` proposes for a module without an embedded manifest.
pub(crate) fn default_manifest(wasm: &[u8], gui: bool) -> Manifest {
    let hash = Sha256::digest(wasm);
    let name = format!("app-{:02x}{:02x}{:02x}{:02x}", hash[0], hash[1], hash[2], hash[3]);
    Manifest {
        title: name.clone(),
        version: "0.0.0".into(),
        kind: if gui { Kind::Gui } else { Kind::Cli },
        commands: vec![name.clone()],
        icon: None,
        launcher: gui,
        grants: Grants::unknown_module(),
        name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rw(p: &str) -> FsGrant {
        FsGrant { path: p.into(), mode: FsMode::Rw }
    }
    fn ro(p: &str) -> FsGrant {
        FsGrant { path: p.into(), mode: FsMode::Ro }
    }

    #[test]
    fn parses_and_downgrades() {
        let m = Manifest::parse(
            r#"
            name = "paint"
            title = "Paint"
            version = "0.1.0"
            kind = "gui"
            commands = ["paint"]
            launcher = true
            [grants]
            fs = [{ path = "/home/user/", mode = "rw" }, { path = "/etc/apps", mode = "rw" },
                  { path = "/", mode = "rw" }, { path = "/bin", mode = "rw" },
                  { path = "/usr", mode = "rw" }, { path = "/usr/share/icons", mode = "rw" }]
            gfx = true
            "#,
        )
        .unwrap();
        assert_eq!(m.kind, Kind::Gui);
        assert!(m.grants.gfx && !m.grants.proc && !m.grants.system);
        assert_eq!(
            m.grants.fs,
            vec![
                rw("/home/user"),
                ro("/etc/apps"),
                ro("/"),
                ro("/bin"),
                ro("/usr"),
                ro("/usr/share/icons")
            ]
        );
        // Defaults and round trip through TOML.
        let m2 = Manifest::parse(&toml::to_string(&m).unwrap()).unwrap();
        assert_eq!(m, m2);
        let d = Manifest::parse("name = \"x\"").unwrap();
        assert_eq!((d.title.as_str(), d.kind, d.grants.fs.len()), ("x", Kind::Cli, 0));
    }

    #[test]
    fn rejects_bad_manifests() {
        for bad in [
            "name = \"Paint\"",
            "name = \"a/b\"",
            "name = \"\"",
            "title = \"no name\"",
            "name = \"x\"\ncommands = [\"../evil\"]",
            "name = \"x\"\ncommands = [\"x.wasm\"]",
            "name = \"x\"\n[grants]\nfs = [{ path = \"home\", mode = \"rw\" }]",
            "name = \"x\"\n[grants]\nfs = [{ path = \"/home/../etc\", mode = \"ro\" }]",
            "name = \"x\"\n[grants]\nfs = [{ path = \"/tmp\", mode = \"rwx\" }]",
        ] {
            assert!(Manifest::parse(bad).is_err(), "accepted {bad:?}");
        }
    }

    #[test]
    fn intersection_never_exceeds_parent() {
        let parent = Grants { proc: true, fs: vec![ro("/home/user"), rw("/home/user/docs")], ..Default::default() };
        let child = Grants {
            proc: true,
            gfx: true,
            system: true,
            net: true,
            fs: vec![rw("/home/user"), rw("/tmp")],
        };
        let g = child.intersect(&parent);
        assert!(g.proc && !g.gfx && !g.system && !g.net);
        assert!(child.intersect(&child).net && !parent.intersect(&child).net);
        assert_eq!(g.mode_for("/home/user/a"), Some(FsMode::Ro));
        assert_eq!(g.mode_for("/home/user/docs/a"), Some(FsMode::Rw));
        assert_eq!(g.mode_for("/tmp"), None);
        assert_eq!(g.mode_for("/etc"), None);

        let sys = Grants { system: true, proc: true, fs: vec![rw("/home/user")], ..Default::default() };
        let g = Grants::unknown_module().intersect(&sys);
        assert_eq!(g.fs, vec![rw("/home/user")]);
        let g = Grants { system: true, ..Default::default() }.intersect(&sys);
        assert!(g.system && g.fs.iter().all(|f| f.mode == FsMode::Ro));
        assert_eq!(g.mode_for("/home/user"), Some(FsMode::Ro));
        // Longest prefix wins, and /bin is never writable.
        assert_eq!(sys.mode_for("/home/user/x"), Some(FsMode::Rw));
        assert_eq!(sys.mode_for("/bin/x"), Some(FsMode::Ro));
    }
}
