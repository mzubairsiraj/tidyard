//! Category detection: labels for known heavy directories.
//!
//! A file's category is decided by the *outermost* known directory name in
//! its path relative to the scan root (so `node_modules/foo/dist/x.js` is
//! `node_modules`, not `build_output`). Categories are labels only — they
//! never imply "safe to delete"; that judgement is the classifier's job in
//! a later spike.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    NodeModules,
    RustTarget,
    Git,
    PythonVenv,
    PythonCache,
    NextBuild,
    BuildOutput,
    AgentState,
    LocalCiCache,
    PackageCache,
    Worktree,
    DockerImage,
    DockerContainer,
    DockerVolume,
    DockerBuildCache,
    Other,
}

impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Category::NodeModules => "node_modules",
            Category::RustTarget => "rust target",
            Category::Git => ".git",
            Category::PythonVenv => "python venv",
            Category::PythonCache => "python cache",
            Category::NextBuild => ".next",
            Category::BuildOutput => "build output (dist/build)",
            Category::AgentState => "agent state",
            Category::LocalCiCache => "local CI (act) cache",
            Category::PackageCache => "package cache",
            Category::Worktree => "git worktree",
            Category::DockerImage => "docker image",
            Category::DockerContainer => "docker container",
            Category::DockerVolume => "docker volume",
            Category::DockerBuildCache => "docker build cache",
            Category::Other => "other",
        }
    }

    /// Stable snake_case key (DB storage, JSON).
    pub fn key(self) -> &'static str {
        match self {
            Category::NodeModules => "node_modules",
            Category::RustTarget => "rust_target",
            Category::Git => "git",
            Category::PythonVenv => "python_venv",
            Category::PythonCache => "python_cache",
            Category::NextBuild => "next_build",
            Category::BuildOutput => "build_output",
            Category::AgentState => "agent_state",
            Category::LocalCiCache => "local_ci_cache",
            Category::PackageCache => "package_cache",
            Category::Worktree => "worktree",
            Category::DockerImage => "docker_image",
            Category::DockerContainer => "docker_container",
            Category::DockerVolume => "docker_volume",
            Category::DockerBuildCache => "docker_build_cache",
            Category::Other => "other",
        }
    }

    pub fn from_key(key: &str) -> Option<Category> {
        Some(match key {
            "node_modules" => Category::NodeModules,
            "rust_target" => Category::RustTarget,
            "git" => Category::Git,
            "python_venv" => Category::PythonVenv,
            "python_cache" => Category::PythonCache,
            "next_build" => Category::NextBuild,
            "build_output" => Category::BuildOutput,
            "agent_state" => Category::AgentState,
            "local_ci_cache" => Category::LocalCiCache,
            "package_cache" => Category::PackageCache,
            "worktree" => Category::Worktree,
            "docker_image" => Category::DockerImage,
            "docker_container" => Category::DockerContainer,
            "docker_volume" => Category::DockerVolume,
            "docker_build_cache" => Category::DockerBuildCache,
            "other" => Category::Other,
            _ => return None,
        })
    }

    /// Category for a single directory name, if it is a known heavy dir.
    pub fn from_dir_name(name: &str) -> Option<Category> {
        Some(match name {
            "node_modules" => Category::NodeModules,
            "target" => Category::RustTarget,
            ".git" => Category::Git,
            ".venv" | "venv" | ".virtualenv" => Category::PythonVenv,
            "__pycache__" | ".pytest_cache" | ".mypy_cache" => Category::PythonCache,
            ".next" => Category::NextBuild,
            "dist" | "build" | "out" => Category::BuildOutput,
            // AI coding-agent state folders (Claude Code, Codex, Cursor,
            // Copilot, generic agent worktree/state dirs).
            ".claude"
            | ".codex"
            | ".cursor"
            | ".copilot"
            | ".aider"
            | ".continue"
            | ".windsurf"
            | ".gemini"
            | ".codeium"
            | ".github-copilot"
            | "github-copilot"
            | "github.copilot-chat" => Category::AgentState,
            // nektos/act local GitHub Actions cache/artifacts.
            ".act" | "act-cache" => Category::LocalCiCache,
            // Package-manager caches by their conventional names.
            ".npm" | ".pnpm-store" | ".yarn" | ".cargo" | ".rustup" | ".cache" => {
                Category::PackageCache
            }
            _ => return None,
        })
    }

    /// Category for `path` relative to scan `root`: outermost known dir wins.
    /// The root's own name counts too (scanning a `node_modules` directly
    /// labels everything inside it).
    pub fn for_path(root: &Path, path: &Path) -> Category {
        if let Some(name) = root.file_name().and_then(|n| n.to_str()) {
            if let Some(cat) = Category::from_dir_name(name) {
                return cat;
            }
        }
        if let Ok(rel) = path.strip_prefix(root) {
            // Only directory components count, not the file name itself.
            // Peekable iteration avoids collecting components per file
            // (Phase C: this runs once per scanned file).
            let mut comps = rel.components().peekable();
            while let Some(comp) = comps.next() {
                if comps.peek().is_none() {
                    break; // last component is the file/dir name itself
                }
                if let Some(name) = comp.as_os_str().to_str() {
                    if let Some(cat) = Category::from_dir_name(name) {
                        return cat;
                    }
                }
            }
        }
        Category::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn outermost_known_dir_wins() {
        let root = PathBuf::from("/home/dev/project");
        assert_eq!(
            Category::for_path(&root, &root.join("node_modules/foo/dist/x.js")),
            Category::NodeModules
        );
        assert_eq!(
            Category::for_path(&root, &root.join("target/debug/app")),
            Category::RustTarget
        );
        assert_eq!(
            Category::for_path(&root, &root.join("src/main.rs")),
            Category::Other
        );
        // A file literally named "target" is not a category.
        assert_eq!(
            Category::for_path(&root, &root.join("target")),
            Category::Other
        );
    }

    #[test]
    fn root_name_counts() {
        let root = PathBuf::from("/home/dev/project/node_modules");
        assert_eq!(
            Category::for_path(&root, &root.join("react/index.js")),
            Category::NodeModules
        );
    }
}
