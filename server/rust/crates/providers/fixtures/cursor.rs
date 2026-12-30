//! Offline CLI double. Accept only ephemeral test inputs.
use std::env;
fn main() {
    assert!(env::var_os("AGENTSDOCK_AGENT_TOKEN").is_none());
    assert!(env::var_os("ANTHROPIC_API_KEY").is_none());
    assert_eq!(env::var("DIRENV_DISABLE").unwrap(), "1");
    let key = env::var("CURSOR_API_KEY").unwrap_or_default();
    match env::args().nth(1).as_deref() {
        Some("--help") => println!(
            "--print --output-format stream-json --resume --model --trust --mode plan --force --list-models"
        ),
        Some("about") => println!("About Cursor CLI\nSubscription Tier  Pro"),
        Some("status") => println!("Logged in as fixture@example.invalid"),
        Some("--version") => println!("2026.09.26-qa"),
        Some("--list-models") => {
            assert!(key.starts_with("test-"));
            assert_eq!(env::var("AGENT_CLI_CREDENTIAL_STORE").unwrap(), "memory");
            assert_eq!(
                env::var("CURSOR_API_ENDPOINT").unwrap(),
                "https://api2.cursor.sh"
            );
            assert_eq!(env::var("CURSOR_AUTH_TOKEN").unwrap(), "");
            println!(
                "Available models\nauto - Automatic (default)\nalpha - Alpha\n{key} - Exclude this row"
            );
            return;
        }
        _ => std::process::exit(2),
    }
    assert!(key.is_empty());
}
