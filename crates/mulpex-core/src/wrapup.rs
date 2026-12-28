//! Wrap Up: what an instance is told when the user wants to close it.
//!
//! One text, two ways in. ⌘⌥W sends it as a hub message from Mulpex
//! (`Core::wrap_up`), which reaches a claude, a codex and a local coder alike;
//! typing `/wrap-up` in a claude loads it as the generated plugin's skill
//! (`state_dir::write_state_dir`). A codex has no per-launch skills, so it only
//! gets the first. → docs/sessions.md

/// How the text starts, and how an unread one is recognised in an inbox.
pub const START: &str = "The user wants to close you (Wrap Up).";

pub fn is_wrap_up_mail(text: &str) -> bool {
    text.starts_with(START)
}

const BODY: &str = r#"Check that nothing would be lost, then either close yourself or say why not. This is not an order to finish: if you are in the middle of a task, stop at the next safe point and start nothing new.

Go through all of these. Verify each one now (git status, the hub tools), don't answer from memory:

1. The task. Is what the user asked for done, and did they get the answer? Unfinished steps, failing tests, work waiting for their QA or approval, or a question they have not answered: a reason to stay.
2. Hub mail. Call mcp__mulpex__hub_inbox and handle what is there. Someone still waiting for something from you: a reason to stay.
3. What you learned. Save what a future instance would need and could not find in the code: your memory if you have one, and the repo's own docs and rules (CLAUDE.md, AGENTS.md, docs pages) where your work made them wrong or incomplete. Nothing new is a fine answer; don't invent notes. If you hold a Mulpex role, bring its ROLE.md and NOTES.md up to date and commit that folder only, as the role's rules say. If the project's Board is in use and has a card you work on, bring it up to date.
4. Your changes. Uncommitted changes YOU made, including the docs from step 3, commits you made that are not pushed when this project's rules say to push, a worktree or branch of yours that is not merged, a stash: a reason to stay. Don't commit, push, merge, discard or delete any of it to get past this check. Changes other instances made in the shared tree are not yours: ignore them.
5. What you started. Instances and terminals YOU opened: close the finished ones (mcp__mulpex__hub_close, mcp__mulpex__hub_terminal_close). One still working: a reason to stay. Never close one the user or another instance opened. Background commands you started die with you: stop those nobody needs, and one that must keep running is a reason to stay. Something you left running outside Mulpex (a detached process, a container, a remote job) is worth a mention.
6. Your orchestrator. If another instance spawned you and does not have your final result yet, mcp__mulpex__hub_send it a short final report, also when you stay.

Then, in the language the user writes to you in:

- Nothing to stay for: call mcp__mulpex__hub_close with to: "self" and end with one or two short lines saying what you saved or closed. The user has about 5 seconds to read them. Don't ask for permission first.
- Any reason to stay: do NOT close yourself. Say "Not closing yet", list each reason in one short line (name the files, branches or instances), and say what you suggest for each. Once the user has settled them, check again and close yourself without being asked twice."#;

pub fn message() -> String {
    format!("{START} {BODY}")
}

/// When a claude may start the skill itself. The user often asks for it inside a
/// longer message ("deploy, then /wrap-up"), which Claude Code does not expand:
/// the claude has to call the skill, so `disable-model-invocation` must stay off.
/// This line is what keeps one from closing a row nobody asked to close.
const DESCRIPTION: &str = "Check that nothing would be lost, then close this instance, or say why not. \
Use ONLY when the user asks for it: they write /wrap-up anywhere in a message, or tell you to wrap up and close yourself. \
If they want it after some work (\"/wrap-up when finished\"), finish that work first, then call this. \
Never start it on your own because a task is done.";

/// `skills/wrap-up/SKILL.md`.
pub fn skill_md() -> String {
    format!("---\nname: wrap-up\ndescription: {}\n---\n\n{}\n", serde_json::json!(DESCRIPTION), message())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ways_in_carry_the_same_text() {
        assert!(is_wrap_up_mail(&message()));
        assert!(skill_md().contains(&message()));
        assert!(skill_md().starts_with("---\nname: wrap-up\n"));
        // A claude asked for it mid-message must be able to start it, and only then.
        assert!(!skill_md().contains("disable-model-invocation"));
        assert!(skill_md().contains("Use ONLY when the user asks"));
        // The description holds quotes and colons, so it is one quoted YAML line.
        let line = skill_md().lines().nth(2).unwrap().to_string();
        let v: String = serde_json::from_str(line.strip_prefix("description: ").unwrap()).unwrap();
        assert_eq!(v, DESCRIPTION);
    }
}
