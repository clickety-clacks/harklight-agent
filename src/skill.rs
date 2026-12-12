use clap::ValueEnum;

#[derive(Clone, Copy, Debug, ValueEnum)]
pub(crate) enum Harness {
    Codex,
    ClaudeCode,
    Pi,
    Antigravity,
    Tightbeam,
}

/// The frontmatter line that identifies skills installed by setup.
pub(crate) const INSTALLED_BY: &str = "installed-by: harklight-agent setup";

pub(crate) fn text(harness: Harness, installed: bool) -> String {
    const COMMON: &str = include_str!("../skills/common.md");
    const FOCUS: &str = include_str!("../skills/focus.md");
    const CORE: &str = include_str!("../vendor/harklight/core.md");
    let guide = match harness {
        Harness::Codex => include_str!("../skills/codex.md"),
        Harness::ClaudeCode => include_str!("../skills/claude-code.md"),
        Harness::Pi => include_str!("../skills/pi.md"),
        Harness::Antigravity => include_str!("../skills/antigravity.md"),
        Harness::Tightbeam => include_str!("../skills/tightbeam.md"),
    };
    let version = env!("CARGO_PKG_VERSION");
    let mut text = format!(
        "---\nname: harklight\nversion: \"{version}\"\ndescription: >-\n  \
         Send questions, decisions, progress and notices with Harklight and handle the person's replies.\n"
    );
    if installed {
        text.push_str(INSTALLED_BY);
        text.push('\n');
    }
    text.push_str(&format!("---\n\n{COMMON}\n{guide}\n{FOCUS}\n{CORE}"));
    text
}
