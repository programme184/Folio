//! Fixed isolated compatibility-check prompts; no caller authority.
pub(super) const TOOL: &str = "agentsdock_compatibility_ping";
pub(super) const INSTRUCTIONS: &str = "You are checking basic Codex compatibility. Follow only the current check prompt. The only permitted tools are update_plan and agentsdock_compatibility_ping. Do not access files, execute commands, browse, or use integrations.";
pub(super) const PROMPT: &str = "Perform this basic compatibility check only. First call update_plan with one completed step named Compatibility check. Then call agentsdock_compatibility_ping exactly once with an empty object. Reply with exactly the token returned by that tool, without formatting. Do not use any other tools.";
pub(super) const SUMMARY_PROMPT: &str = "Without using any tools, compare 17 times 23 with 19 times 21. Work out which product is larger, then answer in one short sentence.";
