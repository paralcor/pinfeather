use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_pinfeather-cli");
const TOKEN: &str = "PINFEATHER_TOKEN";

#[test]
fn rejects_missing_credentials_and_unsafe_arguments_without_echo() {
    for (args, token) in [
        (vec!["list"], None),
        (vec!["mcp"], Some("do-not-echo")),
        (vec!["read", "do-not-echo"], None),
        (vec!["list", "do-not-echo"], None),
        (vec!["delete"], None),
    ] {
        let mut cli = Command::new(BIN);
        cli.args(args).env_remove(TOKEN);
        if let Some(value) = token {
            cli.env(TOKEN, value);
        }
        let output = cli.output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(!error.is_empty());
        assert!(!error.contains("do-not-echo"));
    }
}

#[test]
fn requires_two_canonical_v4_token_components() {
    let good = "0123456789ab4def8123456789abcdef";
    for bad in [
        "0123456789AB4DEF8123456789ABCDEF",
        "0123456789ab1def8123456789abcdef",
        "0123456789ab4def0123456789abcdef",
        "01234567-89ab-4def-8123-456789abcdef",
        "0123456789ab4def8123456789abcdef.extra",
        "",
    ] {
        for token in [format!("{bad}.{good}"), format!("{good}.{bad}")] {
            let output = Command::new(BIN)
                .arg("list")
                .env(TOKEN, token)
                .output()
                .unwrap();
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            let error = String::from_utf8(output.stderr).unwrap();
            assert!(error.contains("invalid PINFEATHER_TOKEN"));
            assert!(!error.contains(good));
        }
    }
}
