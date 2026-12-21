//! agent/skill/hook discovery and markdown+frontmatter parsing. walks up from
//! cwd to the git root searching `.opencode/`, `.claude/`, `.agents/`, and
//! `.pi/` (plus `.pi/agent/`), then falls back to `$HOME`-anchored globals
//! (and `$PI_CODING_AGENT_DIR` when set). identical files across directories
//! are deduplicated; differing files with the same name are namespaced by
//! source (`opencode/<name>`, `claude/<name>`, `agents/<name>`, `pi/<name>`).

use crate::config::{SkillsConfig, ToolsConfig};
use crate::permission::PermissionsConfig;
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// canonical harness source namespaces, in priority order.
pub const SOURCES: &[&str] = &["opencode", "claude", "agents", "pi"];

/// flat fallback bases tried at each cwd-walk level after structured subdirs
/// (lookup only; not enumerated for `--list-*`).
const FLAT_LOCAL_BASES: &[(&str, &str)] = &[
    ("opencode", ".opencode"),
    ("claude", ".claude"),
    ("agents", ".agents"),
    ("pi", ".pi"),
    ("pi", ".pi/agent"),
];

const LOCAL_AGENT_SUBDIRS: &[(&str, &str)] = &[
    ("opencode", ".opencode/agents"),
    ("claude", ".claude/agents"),
    ("agents", ".agents/agents"),
    ("pi", ".pi/agents"),
    ("pi", ".pi/prompts"),
    ("pi", ".pi/agent/agents"),
    ("pi", ".pi/agent/prompts"),
];

const LOCAL_SKILL_SUBDIRS: &[(&str, &str)] = &[
    ("opencode", ".opencode/skills"),
    ("claude", ".claude/skills"),
    ("agents", ".agents/skills"),
    ("pi", ".pi/skills"),
    ("pi", ".pi/agent/skills"),
];

const LOCAL_HOOK_SUBDIRS: &[(&str, &str)] = &[
    ("opencode", ".opencode/hooks"),
    ("claude", ".claude/hooks"),
    ("agents", ".agents/hooks"),
    ("pi", ".pi/hooks"),
    ("pi", ".pi/agent/hooks"),
];

#[derive(Deserialize, Debug, Default)]
pub struct AgentFrontmatter {
    pub description: Option<String>,
    pub model: Option<String>,
    pub skills: Option<Vec<String>>,
    #[serde(default)]
    pub tools: ToolsConfig,
    #[serde(default, alias = "permission")]
    pub permissions: PermissionsConfig,
}

#[derive(Deserialize, Debug, Default)]
pub struct SkillFrontmatter {
    pub description: Option<String>,
}

pub struct ParsedDoc<T> {
    pub frontmatter: T,
    pub body: String,
}

/// a raw discovered item before deduplication and conflict namespacing.
pub struct Candidate<T> {
    pub source: &'static str,
    pub base_name: String,
    pub content: Vec<u8>,
    pub value: T,
}

pub fn parse_markdown_with_frontmatter<T: serde::de::DeserializeOwned + Default>(
    content: &str,
) -> Result<ParsedDoc<T>, Box<dyn std::error::Error>> {
    if content.starts_with("---\n") || content.starts_with("---\r\n") {
        if let Some(end_idx) = content[4..].find("\n---") {
            let frontmatter_str = &content[4..end_idx + 4];
            let body_start = end_idx + 4 + 4;
            let body_start = if content.len() > body_start
                && content[body_start..].starts_with('\n')
            {
                body_start + 1
            } else if content.len() > body_start + 1 && content[body_start..].starts_with("\r\n") {
                body_start + 2
            } else {
                body_start
            };

            let frontmatter: T = serde_yaml::from_str(frontmatter_str)?;
            let body = content[body_start..].to_string();
            return Ok(ParsedDoc { frontmatter, body });
        }
    }
    Ok(ParsedDoc {
        frontmatter: T::default(),
        body: content.to_string(),
    })
}

/// distinguishes agent vs. skill lookup so the search picks the right
/// per-base subdirectories (e.g. `.pi/prompts` for agents, `.pi/skills` for
/// skills).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Agent,
    Skill,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Agent => "agent",
            Kind::Skill => "skill",
        }
    }
}

/// deduplicates candidates sharing a `base_name` and namespaces remaining
/// cross-source content conflicts as `<source>/<base_name>`.
///
/// preserving input priority order:
/// 1. within the same `(source, base_name)`, the first candidate wins
///    (project-local overrides global).
/// 2. across sources for the same `base_name`, identical `content` bytes are
///    deduplicated (keeping the first-discovered candidate).
/// 3. if 1 unique candidate survives, it keeps `base_name`; if 2+ survive,
///    each is renamed to `<source>/<base_name>`.
pub fn resolve_candidates<T>(candidates: Vec<Candidate<T>>) -> Vec<(String, T)> {
    let mut grouped: BTreeMap<String, Vec<Candidate<T>>> = BTreeMap::new();
    for cand in candidates {
        grouped.entry(cand.base_name.clone()).or_default().push(cand);
    }

    let mut out = Vec::new();
    for (base_name, group) in grouped {
        let mut seen_sources = HashSet::new();
        let mut seen_contents: HashSet<Vec<u8>> = HashSet::new();
        let mut unique: Vec<(&'static str, T)> = Vec::new();

        for cand in group {
            if !seen_sources.insert(cand.source) {
                continue;
            }
            if !seen_contents.insert(cand.content) {
                continue;
            }
            unique.push((cand.source, cand.value));
        }

        if unique.len() == 1 {
            let (_, value) = unique.into_iter().next().unwrap();
            out.push((base_name, value));
        } else {
            for (source, value) in unique {
                out.push((format!("{}/{}", source, base_name), value));
            }
        }
    }

    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// returns Pi's global agent dir (`$PI_CODING_AGENT_DIR` when non-empty, else
/// `$HOME/.pi/agent`).
fn pi_global_dir() -> Option<PathBuf> {
    if let Ok(dir) = env::var("PI_CODING_AGENT_DIR") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join(".pi/agent"))
}

fn walk_local_dirs(subdirs: &[(&'static str, &str)]) -> Vec<(&'static str, PathBuf)> {
    let mut out = Vec::new();
    let mut current_dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    loop {
        for &(source, sub) in subdirs {
            out.push((source, current_dir.join(sub)));
        }
        if current_dir.join(".git").exists() {
            break;
        }
        if !current_dir.pop() {
            break;
        }
    }
    out
}

fn global_subdirs(kind: Kind) -> Vec<(&'static str, PathBuf)> {
    let mut out = Vec::new();
    if let Ok(home) = env::var("HOME") {
        let h = PathBuf::from(home);
        match kind {
            Kind::Agent => {
                out.push(("opencode", h.join(".config/opencode/agents")));
                out.push(("claude", h.join(".claude/agents")));
                out.push(("agents", h.join(".agents/agents")));
            }
            Kind::Skill => {
                out.push(("opencode", h.join(".config/opencode/skills")));
                out.push(("claude", h.join(".claude/skills")));
                out.push(("agents", h.join(".agents/skills")));
            }
        }
    }
    if let Some(pi) = pi_global_dir() {
        match kind {
            Kind::Agent => {
                out.push(("pi", pi.join("agents")));
                out.push(("pi", pi.join("prompts")));
            }
            Kind::Skill => {
                out.push(("pi", pi.join("skills")));
            }
        }
    }
    out
}

fn flat_global_bases() -> Vec<(&'static str, PathBuf)> {
    let mut out = Vec::new();
    if let Ok(home) = env::var("HOME") {
        let h = PathBuf::from(home);
        out.push(("opencode", h.join(".config/opencode")));
        out.push(("claude", h.join(".claude")));
        out.push(("agents", h.join(".agents")));
    }
    if let Some(pi) = pi_global_dir() {
        out.push(("pi", pi));
    }
    out
}

fn structured_dirs(kind: Kind) -> Vec<(&'static str, PathBuf)> {
    let local = match kind {
        Kind::Agent => LOCAL_AGENT_SUBDIRS,
        Kind::Skill => LOCAL_SKILL_SUBDIRS,
    };
    let mut dirs = walk_local_dirs(local);
    dirs.extend(global_subdirs(kind));
    dirs
}

fn flat_dirs() -> Vec<(&'static str, PathBuf)> {
    let mut dirs = walk_local_dirs(FLAT_LOCAL_BASES);
    dirs.extend(flat_global_bases());
    dirs
}

/// returns `(source, hooks_dir)` search roots in priority order (project bases
/// walking up to git root, then global bases including Pi).
pub fn hook_search_dirs() -> Vec<(&'static str, PathBuf)> {
    let mut out = walk_local_dirs(LOCAL_HOOK_SUBDIRS);
    if let Ok(home) = env::var("HOME") {
        let h = PathBuf::from(home);
        out.push(("opencode", h.join(".config/opencode/hooks")));
        out.push(("claude", h.join(".claude/hooks")));
        out.push(("agents", h.join(".agents/hooks")));
    }
    if let Some(pi) = pi_global_dir() {
        out.push(("pi", pi.join("hooks")));
    }
    out
}

fn split_source_prefix(name: &str) -> Option<(&'static str, &str)> {
    let (prefix, rest) = name.split_once('/')?;
    if rest.is_empty() {
        return None;
    }
    SOURCES
        .iter()
        .copied()
        .find(|s| *s == prefix)
        .map(|s| (s, rest))
}

fn lookup_in_dir(kind: Kind, dir: &Path, base_name: &str) -> Option<PathBuf> {
    if kind == Kind::Skill {
        let skill_md = dir.join(base_name).join("SKILL.md");
        if skill_md.is_file() {
            return Some(skill_md);
        }
    }
    let md = dir.join(format!("{}.md", base_name));
    if md.is_file() {
        return Some(md);
    }
    None
}

fn collect_named_candidates(
    kind: Kind,
    dirs: &[(&'static str, PathBuf)],
    base_name: &str,
) -> Vec<Candidate<PathBuf>> {
    let mut cands = Vec::new();
    for (source, dir) in dirs {
        if let Some(path) = lookup_in_dir(kind, dir, base_name) {
            let content = fs::read(&path).unwrap_or_default();
            cands.push(Candidate {
                source,
                base_name: base_name.to_string(),
                content,
                value: path,
            });
        }
    }
    cands
}

fn resolve_item_path(kind: Kind, name: &str) -> Result<PathBuf, String> {
    let structured = structured_dirs(kind);
    let flat = flat_dirs();

    if let Some((source, base_name)) = split_source_prefix(name) {
        for &(s, ref dir) in structured.iter().chain(flat.iter()) {
            if s == source {
                if let Some(path) = lookup_in_dir(kind, dir, base_name) {
                    return Ok(path);
                }
            }
        }
        return Err(format!(
            "{} '{}' not found in {} directories",
            kind.label(),
            name,
            source
        ));
    }

    for dirs in [&structured, &flat] {
        let resolved = resolve_candidates(collect_named_candidates(kind, dirs, name));
        if resolved.len() == 1 {
            return Ok(resolved.into_iter().next().unwrap().1);
        }
        if resolved.len() > 1 {
            let choices: Vec<&str> = resolved.iter().map(|(n, _)| n.as_str()).collect();
            return Err(format!(
                "{} '{}' has differing definitions across directories; specify one of: {}",
                kind.label(),
                name,
                choices.join(", ")
            ));
        }
    }

    Err(format!(
        "{} '{}' not found in .opencode/, .claude/, .agents/, or .pi/ directories",
        kind.label(),
        name
    ))
}

/// finds all agents or skills in structured subdirs across all base
/// directories. identical files are deduplicated; differing files with the
/// same name across sources are namespaced as `<source>/<name>`.
pub fn find_all_in_dirs(kind: Kind) -> Vec<(String, PathBuf)> {
    let mut cands = Vec::new();

    for (source, search_dir) in structured_dirs(kind) {
        let Ok(entries) = fs::read_dir(&search_dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();

        for path in paths {
            let item = if kind == Kind::Skill && path.is_dir() && path.join("SKILL.md").is_file() {
                path.file_name()
                    .and_then(|s| s.to_str())
                    .map(|n| (n.to_string(), path.join("SKILL.md")))
            } else if path.is_file() && path.extension().is_some_and(|e| e == "md") {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string);
                stem.map(|n| (n, path))
            } else {
                None
            };
            if let Some((base_name, file_path)) = item {
                let content = fs::read(&file_path).unwrap_or_default();
                cands.push(Candidate {
                    source,
                    base_name,
                    content,
                    value: file_path,
                });
            }
        }
    }

    resolve_candidates(cands)
}

pub fn load_agent(
    agent_name: &str,
) -> Result<ParsedDoc<AgentFrontmatter>, Box<dyn std::error::Error>> {
    let path = resolve_item_path(Kind::Agent, agent_name)?;
    let content = fs::read_to_string(&path)?;
    parse_markdown_with_frontmatter(&content)
        .map_err(|e| format!("agent '{}' ({}): {}", agent_name, path.display(), e).into())
}

pub fn load_skill(
    skill_name: &str,
) -> Result<ParsedDoc<SkillFrontmatter>, Box<dyn std::error::Error>> {
    let path = resolve_item_path(Kind::Skill, skill_name)?;
    let content = fs::read_to_string(&path)?;
    parse_markdown_with_frontmatter(&content)
        .map_err(|e| format!("skill '{}' ({}): {}", skill_name, path.display(), e).into())
}

/// appends skill contents to a system prompt. skills not enabled by
/// `config` are skipped with a warning.
pub fn append_skills(system_prompt: &mut String, skill_names: &[String], config: &SkillsConfig) {
    let allowed: Vec<&String> = skill_names
        .iter()
        .filter(|n| {
            if config.is_active(n) {
                true
            } else {
                eprintln!("warning: skill '{}' disabled by config", n);
                false
            }
        })
        .collect();
    if allowed.is_empty() {
        return;
    }
    system_prompt.push_str("\n\n# skills\n");
    for skill_name in allowed {
        match load_skill(skill_name) {
            Ok(skill) => {
                system_prompt.push_str(&format!("\n## {}\n", skill_name));
                if let Some(desc) = skill.frontmatter.description {
                    system_prompt.push_str(&format!("description: {}\n", desc));
                }
                system_prompt.push_str(&format!("{}\n", skill.body));
            }
            Err(e) => {
                eprintln!("warning: failed to load skill '{}': {}", skill_name, e);
            }
        }
    }
}

pub fn build_system_prompt(
    agent: &ParsedDoc<AgentFrontmatter>,
    skills_config: &SkillsConfig,
) -> String {
    let mut system_prompt = agent.body.clone();
    if let Some(skills) = &agent.frontmatter.skills {
        append_skills(&mut system_prompt, skills, skills_config);
    }
    system_prompt
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(source: &'static str, name: &str, body: &str, id: &str) -> Candidate<&'static str> {
        Candidate {
            source,
            base_name: name.to_string(),
            content: body.as_bytes().to_vec(),
            value: Box::leak(id.to_string().into_boxed_str()),
        }
    }

    #[test]
    fn test_resolve_candidates_dedupes_identical_across_sources() {
        let out = resolve_candidates(vec![
            cand("opencode", "review", "same", "oc"),
            cand("claude", "review", "same", "cl"),
            cand("pi", "review", "same", "pi"),
        ]);
        assert_eq!(out, vec![("review".to_string(), "oc")]);
    }

    #[test]
    fn test_resolve_candidates_namespaces_differing_content() {
        let out = resolve_candidates(vec![
            cand("opencode", "review", "alpha", "oc"),
            cand("claude", "review", "alpha", "cl"),
            cand("pi", "review", "beta", "pi"),
        ]);
        assert_eq!(
            out,
            vec![
                ("opencode/review".to_string(), "oc"),
                ("pi/review".to_string(), "pi"),
            ]
        );
    }

    #[test]
    fn test_resolve_candidates_local_overrides_global_same_source() {
        let out = resolve_candidates(vec![
            cand("pi", "review", "local-v2", "local"),
            cand("pi", "review", "global-v1", "global"),
        ]);
        assert_eq!(out, vec![("review".to_string(), "local")]);
    }
}
