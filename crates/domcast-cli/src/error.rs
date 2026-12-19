use serde::Serialize;

/// Exact semantic exit codes from `SCHEMA.md` §6.
pub const EXIT_OK: i32 = 0;
pub const EXIT_BAD_ARGS: i32 = 2;
pub const EXIT_NOT_FOUND: i32 = 3;
pub const EXIT_EXISTS: i32 = 4;
pub const EXIT_BROWSER: i32 = 5;
pub const EXIT_POLICY_FAIL: i32 = 6;

#[derive(Debug, Clone)]
pub struct CliError {
    pub exit_code: i32,
    pub code: &'static str,
    pub message: String,
    pub hint: String,
    pub retryable: bool,
    pub next_commands: Vec<String>,
}

impl CliError {
    pub fn bad_args(code: &'static str, message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_BAD_ARGS,
            code,
            message: message.into(),
            hint: hint.into(),
            retryable: false,
            next_commands: Vec::new(),
        }
    }

    pub fn not_found(code: &'static str, message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_NOT_FOUND,
            code,
            message: message.into(),
            hint: hint.into(),
            retryable: false,
            next_commands: Vec::new(),
        }
    }

    pub fn exists(path: &str) -> Self {
        Self {
            exit_code: EXIT_EXISTS,
            code: "OUTPUT_EXISTS",
            message: format!("Output file '{path}' already exists"),
            hint: "Pass --force to overwrite, pick a different -o path, or use --in-place.".into(),
            retryable: false,
            next_commands: vec!["--force".to_string()],
        }
    }

    pub fn browser(code: &'static str, message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_BROWSER,
            code,
            message: message.into(),
            hint: hint.into(),
            retryable: true,
            next_commands: Vec::new(),
        }
    }

    pub fn policy(code: &'static str, message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            exit_code: EXIT_POLICY_FAIL,
            code,
            message: message.into(),
            hint: hint.into(),
            retryable: false,
            next_commands: Vec::new(),
        }
    }

    pub fn with_next(mut self, cmds: impl IntoIterator<Item = String>) -> Self {
        self.next_commands = cmds.into_iter().collect();
        self
    }

    pub fn print(&self, json_mode: bool) {
        if json_mode {
            #[derive(Serialize)]
            struct Envelope<'a> {
                ok: bool,
                error: ErrorBody<'a>,
            }
            #[derive(Serialize)]
            struct ErrorBody<'a> {
                code: &'a str,
                message: &'a str,
                hint: &'a str,
                retryable: bool,
                #[serde(skip_serializing_if = "slice_is_empty")]
                next_commands: &'a [String],
            }
            fn slice_is_empty(s: &&[String]) -> bool {
                s.is_empty()
            }
            let env = Envelope {
                ok: false,
                error: ErrorBody {
                    code: self.code,
                    message: &self.message,
                    hint: &self.hint,
                    retryable: self.retryable,
                    next_commands: &self.next_commands,
                },
            };
            if let Ok(s) = serde_json::to_string_pretty(&env) {
                println!("{s}");
            }
        } else {
            eprintln!("error [{}]: {}", self.code, self.message);
            if !self.hint.is_empty() {
                eprintln!("hint: {}", self.hint);
            }
            for cmd in &self.next_commands {
                eprintln!("next: {cmd}");
            }
        }
    }
}
