use std::path::Path;

use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};

use crate::types::FileReference;

/// Default contents written by `quarterdeck init` into `.quarterdeck/ignore`.
pub const DEFAULT_IGNORE_PATTERNS: &str = r#"# Secrets and credentials
*.env
.env.*
credentials.json
*.pem
*.key
*.p12
*.pfx
id_rsa*
id_ed25519*

# Package manager tokens
.npmrc
.pypirc

# Cloud credentials
.aws/credentials
.gcloud/
"#;

/// Filters file references based on gitignore-style patterns loaded from
/// `.quarterdeck/ignore` in the project directory.
///
/// If the ignore file does not exist the guard is permissive: nothing is
/// ignored. If the file exists but contains only comments or blank lines the
/// guard is also permissive.
pub struct PrivacyGuard {
    /// Compiled glob set for positive patterns (things to ignore).
    ignore_set: GlobSet,

    /// Compiled glob set for negation patterns (things to un-ignore).
    /// Applied after ignore_set: if a path matches negation_set it is kept.
    negation_set: GlobSet,
}

impl PrivacyGuard {
    /// Load ignore patterns from `<project_dir>/.quarterdeck/ignore`.
    ///
    /// Returns a permissive guard (nothing ignored) if the file does not exist.
    pub fn load(project_dir: &Path) -> Result<Self> {
        let ignore_file = project_dir.join(".quarterdeck").join("ignore");

        if !ignore_file.exists() {
            return Ok(Self::permissive());
        }

        let contents = std::fs::read_to_string(&ignore_file)
            .with_context(|| format!("reading ignore file at {}", ignore_file.display()))?;

        Self::from_patterns(&contents)
    }

    /// Build a `PrivacyGuard` from a string of gitignore-style patterns.
    ///
    /// Exposed for testing without touching the filesystem.
    pub fn from_patterns(contents: &str) -> Result<Self> {
        let mut ignore_builder = GlobSetBuilder::new();
        let mut negation_builder = GlobSetBuilder::new();

        for line in contents.lines() {
            let line = line.trim();

            // Skip blank lines and comments.
            if line.is_empty() || line.starts_with('#') {
                continue;
            }

            if let Some(negated) = line.strip_prefix('!') {
                // Negation pattern: keep files that would otherwise be ignored.
                let glob = build_glob(negated)
                    .with_context(|| format!("invalid negation pattern: {line}"))?;
                negation_builder.add(glob);
            } else {
                let glob = build_glob(line)
                    .with_context(|| format!("invalid ignore pattern: {line}"))?;
                ignore_builder.add(glob);
            }
        }

        let ignore_set = ignore_builder.build().context("building ignore glob set")?;
        let negation_set = negation_builder.build().context("building negation glob set")?;

        Ok(Self { ignore_set, negation_set })
    }

    /// Returns a guard that ignores nothing (permissive).
    pub fn permissive() -> Self {
        // Empty GlobSetBuilders produce a GlobSet that matches nothing.
        let ignore_set = GlobSetBuilder::new().build().expect("empty glob set always builds");
        let negation_set = GlobSetBuilder::new().build().expect("empty glob set always builds");
        Self { ignore_set, negation_set }
    }

    /// Returns `true` if `path` should be excluded from file references.
    ///
    /// A path is ignored when it matches at least one positive pattern and
    /// does NOT match any negation pattern (i.e., `!pattern` overrides).
    pub fn should_ignore(&self, path: &str) -> bool {
        if !self.ignore_set.is_match(path) {
            return false;
        }
        // A negation match overrides the positive match.
        !self.negation_set.is_match(path)
    }

    /// Filter a list of file references, removing those whose paths are ignored.
    pub fn filter_file_references(&self, refs: Vec<FileReference>) -> Vec<FileReference> {
        refs.into_iter().filter(|r| !self.should_ignore(&r.path)).collect()
    }
}

/// Convert a single gitignore-style pattern string into a [`Glob`].
///
/// Handles two extra cases beyond what `globset` does out of the box:
///
/// - **Directory patterns ending in `/`**: strip the trailing slash and match
///   as `**/<pattern>/**` so that any file inside the named directory is
///   matched, regardless of where in the tree the directory appears.
/// - **Patterns without `/` or `**/`**: prepend `**/` so that e.g. `*.env`
///   matches `/foo/bar/test.env` in addition to `test.env` at the root.
fn build_glob(pattern: &str) -> Result<Glob> {
    // Directory pattern: strip trailing slash, turn into `**/<dir>/**`.
    let glob_str = if let Some(dir) = pattern.strip_suffix('/') {
        if dir.starts_with("**/") {
            format!("{dir}/**")
        } else if dir.contains('/') {
            // Absolute-ish path: match as-is with trailing wildcard.
            format!("{dir}/**")
        } else {
            // Bare directory name: match at any depth.
            format!("**/{dir}/**")
        }
    } else if pattern.contains('/') && !pattern.starts_with("**/") {
        // Pattern contains a slash but is not a recursive glob — treat as
        // path-relative (anchored). Leave unchanged so globset handles it.
        pattern.to_string()
    } else if !pattern.contains("**") {
        // Simple filename or extension pattern — match anywhere in the tree.
        format!("**/{pattern}")
    } else {
        pattern.to_string()
    };

    Glob::new(&glob_str).with_context(|| format!("building glob from pattern: {glob_str}"))
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::FileAction;

    fn guard(patterns: &str) -> PrivacyGuard {
        PrivacyGuard::from_patterns(patterns).expect("valid patterns")
    }

    fn file_ref(path: &str) -> FileReference {
        FileReference { path: path.to_string(), action: FileAction::Read, lines_changed: None }
    }

    // ── Basic glob matching ───────────────────────────────────────────────────

    #[test]
    fn test_basic_glob_env_extension_matches_dotenv_files() {
        let g = guard("*.env");
        assert!(g.should_ignore(".env"), "*.env matches .env");
        assert!(g.should_ignore("test.env"), "*.env matches test.env");
        assert!(g.should_ignore("/project/config/prod.env"), "*.env matches prod.env in subdir");
        assert!(!g.should_ignore("env.txt"), "*.env does not match env.txt");
        assert!(!g.should_ignore("myenv"), "*.env does not match myenv");
    }

    #[test]
    fn test_basic_glob_dot_env_prefix_matches_dotenv_variants() {
        let g = guard(".env.*");
        assert!(g.should_ignore(".env.local"), ".env.* matches .env.local");
        assert!(g.should_ignore(".env.production"), ".env.* matches .env.production");
        assert!(!g.should_ignore(".env"), ".env.* does not match bare .env");
        assert!(!g.should_ignore("env.local"), ".env.* does not match env.local");
    }

    #[test]
    fn test_extension_match_pem_files() {
        let g = guard("*.pem");
        assert!(g.should_ignore("server.pem"), "*.pem matches server.pem");
        assert!(g.should_ignore("/certs/ca.pem"), "*.pem matches ca.pem in subdir");
        assert!(!g.should_ignore("pem.txt"), "*.pem does not match pem.txt");
        assert!(!g.should_ignore("mypem"), "*.pem does not match mypem");
    }

    #[test]
    fn test_prefix_match_id_rsa_variants() {
        let g = guard("id_rsa*");
        assert!(g.should_ignore("id_rsa"), "id_rsa* matches id_rsa");
        assert!(g.should_ignore("id_rsa.pub"), "id_rsa* matches id_rsa.pub");
        assert!(g.should_ignore("/home/user/.ssh/id_rsa"), "id_rsa* matches id_rsa in subdir");
        assert!(!g.should_ignore("my_id_rsa"), "id_rsa* does not match my_id_rsa");
    }

    #[test]
    fn test_directory_pattern_node_modules_any_depth() {
        let g = guard("**/node_modules/");
        assert!(
            g.should_ignore("node_modules/foo.js"),
            "**/node_modules/ matches node_modules/foo.js"
        );
        assert!(
            g.should_ignore("src/node_modules/bar.js"),
            "**/node_modules/ matches src/node_modules/bar.js"
        );
        assert!(
            g.should_ignore("a/b/c/node_modules/deep/file.ts"),
            "**/node_modules/ matches deeply nested"
        );
    }

    #[test]
    fn test_directory_pattern_bare_secret_dir() {
        let g = guard("secret/");
        assert!(g.should_ignore("secret/key.txt"), "secret/ matches secret/key.txt");
        assert!(g.should_ignore("project/secret/key.txt"), "secret/ matches nested secret/");
        assert!(!g.should_ignore("supersecret/key.txt"), "secret/ does not match supersecret/");
    }

    #[test]
    fn test_exact_filename_match() {
        let g = guard("credentials.json");
        assert!(g.should_ignore("credentials.json"), "exact match at root");
        assert!(g.should_ignore("/home/user/.config/credentials.json"), "exact match in subdir");
        assert!(!g.should_ignore("my-credentials.json"), "no prefix match");
        assert!(!g.should_ignore("credentials.yaml"), "no extension variant");
    }

    // ── Comment and blank line handling ───────────────────────────────────────

    #[test]
    fn test_comment_and_blank_lines_are_ignored() {
        let g = guard("# This is a comment\n\n# Another comment\n*.pem\n\n");
        assert!(g.should_ignore("server.pem"), "pattern after comments still works");
        // The comment text itself is not a pattern.
        assert!(!g.should_ignore("# This is a comment"), "comment line is not a pattern");
    }

    // ── Missing ignore file ───────────────────────────────────────────────────

    #[test]
    fn test_missing_ignore_file_returns_permissive_guard() {
        // Use a temp dir that has no .quarterdeck/ignore file.
        let tmp = tempfile::tempdir().expect("tempdir");
        let guard = PrivacyGuard::load(tmp.path()).expect("load succeeds");
        assert!(!guard.should_ignore(".env"), "permissive guard ignores nothing");
        assert!(!guard.should_ignore("credentials.json"), "permissive guard ignores nothing");
    }

    // ── filter_file_references ────────────────────────────────────────────────

    #[test]
    fn test_filter_file_references_removes_matching_keeps_non_matching() {
        let g = guard("*.env\ncredentials.json");

        let refs = vec![
            file_ref("/project/src/main.rs"),
            file_ref("/project/.env"),
            file_ref("/project/config/app.env"),
            file_ref("/project/credentials.json"),
            file_ref("/project/README.md"),
        ];

        let filtered = g.filter_file_references(refs);

        let paths: Vec<&str> = filtered.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["/project/src/main.rs", "/project/README.md"],
            "only non-ignored paths remain"
        );
    }

    #[test]
    fn test_filter_file_references_empty_list_is_no_op() {
        let g = guard("*.env");
        let filtered = g.filter_file_references(vec![]);
        assert!(filtered.is_empty());
    }

    #[test]
    fn test_filter_file_references_no_matches_returns_all() {
        let g = guard("*.env");
        let refs = vec![file_ref("/project/src/main.rs"), file_ref("/project/README.md")];
        let filtered = g.filter_file_references(refs.clone());
        assert_eq!(filtered.len(), 2, "all refs preserved when none match");
    }

    // ── Negation ─────────────────────────────────────────────────────────────

    #[test]
    fn test_negation_keeps_excepted_file_after_wildcard_ignore() {
        let g = guard("*.env\n!important.env");
        assert!(g.should_ignore("secret.env"), "*.env still ignores other .env files");
        assert!(!g.should_ignore("important.env"), "!important.env keeps the file");
    }

    #[test]
    fn test_negation_in_filter_file_references() {
        let g = guard("*.env\n!safe.env");

        let refs = vec![
            file_ref("/project/secret.env"),
            file_ref("/project/safe.env"),
            file_ref("/project/main.rs"),
        ];

        let filtered = g.filter_file_references(refs);
        let paths: Vec<&str> = filtered.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["/project/safe.env", "/project/main.rs"],
            "negated file passes through"
        );
    }

    // ── Default patterns constant ─────────────────────────────────────────────

    #[test]
    fn test_default_ignore_patterns_parses_without_error() {
        PrivacyGuard::from_patterns(DEFAULT_IGNORE_PATTERNS)
            .expect("DEFAULT_IGNORE_PATTERNS must parse cleanly");
    }

    #[test]
    fn test_default_ignore_patterns_cover_common_secrets() {
        let g = PrivacyGuard::from_patterns(DEFAULT_IGNORE_PATTERNS)
            .expect("DEFAULT_IGNORE_PATTERNS parses");

        assert!(g.should_ignore(".env"), "default covers .env");
        assert!(g.should_ignore("prod.env"), "default covers *.env");
        assert!(g.should_ignore(".env.local"), "default covers .env.*");
        assert!(g.should_ignore("credentials.json"), "default covers credentials.json");
        assert!(g.should_ignore("server.pem"), "default covers *.pem");
        assert!(g.should_ignore("deploy.key"), "default covers *.key");
        assert!(g.should_ignore("id_rsa"), "default covers id_rsa");
        assert!(g.should_ignore("id_rsa.pub"), "default covers id_rsa.pub");
        assert!(g.should_ignore("id_ed25519"), "default covers id_ed25519");
        assert!(g.should_ignore(".npmrc"), "default covers .npmrc");
        assert!(g.should_ignore(".pypirc"), "default covers .pypirc");
    }
}
