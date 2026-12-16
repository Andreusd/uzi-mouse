use crate::core::grid::MouseButton;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RemoteAction {
    Move {
        dx: i32,
        dy: i32,
    },
    Click {
        button: MouseButton,
    },
    ButtonDown {
        button: MouseButton,
    },
    ButtonUp {
        button: MouseButton,
    },
    Scroll {
        dx: i32,
        dy: i32,
    },
    Type {
        text: String,
    },
    /// Strict uinput-only typing for passwords (never touches clipboard, never logged).
    TypeSecret {
        text: String,
    },
    Key {
        key: String,
    },
    Combo {
        modifiers: Vec<String>,
        key: String,
    },
    Clipboard {
        text: String,
    },
    /// Execute a user-configured allowlisted action from `[[remote.actions]]` by ID.
    RunAction {
        id: String,
    },
    Ping,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_remote_messages() {
        let m: RemoteAction = serde_json::from_str(r#"{"type":"move","dx":5,"dy":-3}"#).unwrap();
        assert_eq!(m, RemoteAction::Move { dx: 5, dy: -3 });

        let c: RemoteAction = serde_json::from_str(r#"{"type":"click","button":"right"}"#).unwrap();
        assert_eq!(
            c,
            RemoteAction::Click {
                button: MouseButton::Right
            }
        );

        let k: RemoteAction =
            serde_json::from_str(r#"{"type":"combo","modifiers":["ctrl"],"key":"v"}"#).unwrap();
        assert_eq!(
            k,
            RemoteAction::Combo {
                modifiers: vec!["ctrl".into()],
                key: "v".into()
            }
        );

        let t: RemoteAction =
            serde_json::from_str(r#"{"type":"type","text":"olá mundo"}"#).unwrap();
        assert_eq!(
            t,
            RemoteAction::Type {
                text: "olá mundo".into()
            }
        );

        let s: RemoteAction =
            serde_json::from_str(r#"{"type":"type_secret","text":"s3cr3t!"}"#).unwrap();
        assert_eq!(
            s,
            RemoteAction::TypeSecret {
                text: "s3cr3t!".into()
            }
        );

        let a: RemoteAction =
            serde_json::from_str(r#"{"type":"run_action","id":"tv_on"}"#).unwrap();
        assert_eq!(a, RemoteAction::RunAction { id: "tv_on".into() });
    }
}
