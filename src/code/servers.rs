//! Which language server serves which file, where it is installed and what the root of its project is.
#[allow(unused_imports)]
use crate::os::NxPath;
use std::path::{Path, PathBuf};

pub struct Spec {
    /// what the user is told is missing ("rust-analyzer")
    pub name: &'static str,
    /// commands tried in order: (program, arguments)
    pub commands: &'static [(&'static str, &'static [&'static str])],
    /// files that mark the root of a project of this language
    pub markers: &'static [&'static str],
    /// how to install it (the Help text)
    pub install: &'static str,
}

pub const RUST: Spec = Spec { name: "rust-analyzer", commands: &[("rust-analyzer", &[])], markers: &["Cargo.toml"], install: "rustup component add rust-analyzer" };
pub const TS: Spec = Spec {
    name: "typescript-language-server",
    commands: &[("typescript-language-server", &["--stdio"])],
    markers: &["package.json", "tsconfig.json", "jsconfig.json"],
    install: "npm i -g typescript typescript-language-server",
};
pub const PY: Spec = Spec {
    name: "pyright",
    commands: &[("pyright-langserver", &["--stdio"]), ("pylsp", &[])],
    markers: &["pyproject.toml", "setup.py", "setup.cfg", "requirements.txt", "pyrightconfig.json"],
    install: "npm i -g pyright   (or: pip install python-lsp-server)",
};
pub const GO: Spec = Spec { name: "gopls", commands: &[("gopls", &[])], markers: &["go.work", "go.mod"], install: "go install golang.org/x/tools/gopls@latest" };
pub const PHP: Spec = Spec { name: "intelephense", commands: &[("intelephense", &["--stdio"])], markers: &["composer.json"], install: "npm i -g intelephense" };
pub const C: Spec = Spec {
    name: "clangd",
    commands: &[("clangd", &[])],
    markers: &["compile_commands.json", "compile_flags.txt", ".clangd", "CMakeLists.txt", "meson.build", "Makefile"],
    install: "your distribution's clangd package (pacman -S clang, apt install clangd)",
};
pub const JSON: Spec = Spec {
    name: "vscode-json-language-server",
    commands: &[("vscode-json-language-server", &["--stdio"]), ("vscode-json-languageserver", &["--stdio"])],
    markers: &["package.json"],
    install: "npm i -g vscode-langservers-extracted",
};
pub const CSS: Spec = Spec { name: "vscode-css-language-server", commands: &[("vscode-css-language-server", &["--stdio"])], markers: &["package.json"], install: "npm i -g vscode-langservers-extracted" };
pub const HTML: Spec = Spec { name: "vscode-html-language-server", commands: &[("vscode-html-language-server", &["--stdio"])], markers: &["package.json"], install: "npm i -g vscode-langservers-extracted" };
pub const BASH: Spec = Spec { name: "bash-language-server", commands: &[("bash-language-server", &["start"])], markers: &[], install: "npm i -g bash-language-server" };
pub const YAML: Spec = Spec { name: "yaml-language-server", commands: &[("yaml-language-server", &["--stdio"])], markers: &[], install: "npm i -g yaml-language-server" };

pub const ALL: &[&Spec] = &[&RUST, &TS, &PY, &GO, &PHP, &C, &JSON, &CSS, &HTML, &BASH, &YAML];

/// The LSP language id of a file and the server for it.
pub fn language_of(path: &str) -> Option<(&'static str, &'static Spec)> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
    Some(match ext.as_str() {
        "rs" => ("rust", &RUST),
        "ts" | "mts" | "cts" => ("typescript", &TS),
        "tsx" => ("typescriptreact", &TS),
        "js" | "mjs" | "cjs" => ("javascript", &TS),
        "jsx" => ("javascriptreact", &TS),
        "py" | "pyi" => ("python", &PY),
        "go" => ("go", &GO),
        "php" => ("php", &PHP),
        "c" | "h" => ("c", &C),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => ("cpp", &C),
        "json" | "jsonc" => ("json", &JSON),
        "css" => ("css", &CSS),
        "scss" => ("scss", &CSS),
        "less" => ("less", &CSS),
        "html" | "htm" => ("html", &HTML),
        "sh" | "bash" => ("shellscript", &BASH),
        "yaml" | "yml" => ("yaml", &YAML),
        _ if name == ".bashrc" || name == ".profile" => ("shellscript", &BASH),
        _ => return None,
    })
}

/// The item of Help › Dependencies that installs a server.
pub fn dep_key(name: &str) -> Option<&'static str> {
    Some(match name {
        "rust-analyzer" => "rust-analyzer",
        "typescript-language-server" => "typescript-language-server",
        "pyright" => "pyright",
        "gopls" => "gopls",
        "intelephense" => "intelephense",
        "clangd" => "clangd",
        "vscode-json-language-server" | "vscode-css-language-server" | "vscode-html-language-server" => "vscode-langservers-extracted",
        "bash-language-server" => "bash-language-server",
        "yaml-language-server" => "yaml-language-server",
        _ => return None,
    })
}

/// The first installed command of a server: (full path, arguments).
pub fn find_command(spec: &Spec) -> Option<(String, Vec<String>)> {
    spec.commands.iter().find_map(|(prog, args)| crate::agents::which(prog).map(|p| (p, args.iter().map(|a| a.to_string()).collect())))
}

/// The root of the project of `file` inside `folder`: the outermost folder between them that holds one of the
/// markers (a Cargo workspace rather than one of its crates), else `folder` itself.
pub fn project_root(folder: &Path, file: &Path, markers: &[&str]) -> PathBuf {
    let mut best: Option<PathBuf> = None;
    let mut dir = file.parent();
    while let Some(d) = dir {
        if !d.starts_with(folder) {
            break;
        }
        if markers.iter().any(|m| d.join(m).nx_exists()) {
            best = Some(d.to_path_buf());
        }
        if d == folder {
            break;
        }
        dir = d.parent();
    }
    best.unwrap_or_else(|| folder.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages() {
        assert_eq!(language_of("src/main.rs").unwrap().0, "rust");
        assert_eq!(language_of("a/b.TSX").unwrap().1.name, "typescript-language-server");
        assert_eq!(language_of("x.hpp").unwrap().0, "cpp");
        assert!(language_of("README.md").is_none());
        assert!(language_of("Makefile").is_none());
    }

    #[test]
    fn roots() {
        let base = std::env::temp_dir().join(format!("nx-code-roots-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&base);
        crate::os::fs::create_dir_all(base.join("ws/crates/a/src")).unwrap();
        crate::os::fs::write(base.join("ws/Cargo.toml"), "").unwrap();
        crate::os::fs::write(base.join("ws/crates/a/Cargo.toml"), "").unwrap();
        let f = base.join("ws/crates/a/src/lib.rs");
        assert_eq!(project_root(&base, &f, RUST.markers), base.join("ws"));
        assert_eq!(project_root(&base.join("ws/crates"), &f, RUST.markers), base.join("ws/crates/a"));
        assert_eq!(project_root(&base, &f, &[]), base);
        let _ = crate::os::fs::remove_dir_all(&base);
    }
}
