//! The known command-line AI tools, one table row each: program, label,
//! argument template, output format and default model. Adding a tool is adding
//! a row; nothing else branches on which tool it is.

use std::path::{Path, PathBuf};

use super::SYSTEM_PROMPT;

/// How a tool prints its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Output {
    /// Claude's `stream-json` events, read for text deltas.
    ClaudeJson,
    /// The answer as plain text lines.
    Plain,
}

/// One piece of a tool's command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arg {
    /// Passed as written.
    Lit(&'static str),
    /// `flag`, then the model as its own argument; both left out with no model.
    Model(&'static str),
    /// `flag=model` as one argument; left out with no model.
    ModelJoined(&'static str),
    /// The Sextant system prompt as one argument.
    SystemPrompt,
    /// `flag`, then the path of a file in the working folder (see [`Tool::files`]);
    /// joined with "=" when `joined`.
    WorkFile {
        flag: &'static str,
        name: &'static str,
        joined: bool,
    },
    /// The question as one argument, so a leading "-" or any quote stays part
    /// of it. `flag` precedes it (as its own argument, or joined with "=" when
    /// `joined`); `system` puts the system prompt in front of the question for
    /// tools with no flag for it.
    Question {
        flag: Option<&'static str>,
        joined: bool,
        system: bool,
    },
}

const fn question(flag: Option<&'static str>, joined: bool, system: bool) -> Arg {
    Arg::Question {
        flag,
        joined,
        system,
    }
}

/// What a file written to the working folder before the tool starts holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileBody {
    Text(&'static str),
    /// The system prompt and the question.
    Question,
}

/// How the question reaches the tool when it is not on the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stdin {
    /// Not through standard input.
    No,
    /// The question alone; the tool has the system prompt as an argument.
    Question,
    /// The system prompt and the question.
    WithSystem,
}

/// Denies every tool the model could call, built-in or from an MCP server.
/// Gemini hides denied tools from the model.
const GEMINI_POLICY: &str = "[[rule]]\ntoolName = \"*\"\ndecision = \"deny\"\npriority = 999\n";

#[derive(Debug, PartialEq, Eq)]
pub struct Tool {
    /// The stored name; never changes.
    pub id: &'static str,
    pub program: &'static str,
    pub label: &'static str,
    /// The model used when settings name none.
    pub default_model: Option<&'static str>,
    pub args: &'static [Arg],
    /// Files put in the working folder for each question, named for [`Arg::WorkFile`].
    pub files: &'static [(&'static str, FileBody)],
    pub stdin: Stdin,
    /// Environment variables the tool does not inherit.
    pub env_remove: &'static [&'static str],
    /// A folder whose `.toml` files make the tool ignore the restrictions given
    /// on its command line; the tool is not offered when it holds any.
    pub system_policy_dir: Option<&'static str>,
    pub output: Output,
    /// Text that `program --help` prints for this tool and not for an unrelated
    /// program of the same name. A tool with one is offered only once found.
    pub signature: Option<&'static str>,
}

/// In preference order: Automatic takes the first one installed.
///
/// Each tool is started in an empty folder made for the question, with no
/// project to read. The flags below keep a question from changing files or
/// starting tools, as each tool's own documentation describes them; what each
/// tool still reads is listed in `docs/ASK-AI.md`.
pub const TOOLS: &[Tool] = &[
    Tool {
        id: "claude",
        program: "claude",
        label: "Claude",
        // 1.5 s end to end for a short answer, against 2.4 s for Sonnet.
        default_model: Some("haiku"),
        args: &[
            Arg::Lit("-p"),
            // No settings files: the user's hooks and plugins run for their own
            // sessions, not for every launcher question.
            Arg::Lit("--setting-sources"),
            Arg::Lit(""),
            // No built-in tool, and no MCP server from any configuration.
            Arg::Lit("--tools"),
            Arg::Lit(""),
            Arg::Lit("--strict-mcp-config"),
            Arg::Lit("--disable-slash-commands"),
            Arg::Lit("--no-session-persistence"),
            Arg::Lit("--system-prompt"),
            Arg::SystemPrompt,
            Arg::Lit("--output-format"),
            Arg::Lit("stream-json"),
            Arg::Lit("--include-partial-messages"),
            Arg::Lit("--verbose"),
            Arg::Model("--model"),
            Arg::Lit("--"),
            question(None, false, false),
        ],
        files: &[],
        // Its documentation shows standard input only together with a prompt argument.
        stdin: Stdin::No,
        env_remove: &[],
        system_policy_dir: None,
        output: Output::ClaudeJson,
        signature: None,
    },
    // Read-only sandbox (its default, stated), no user config file (where MCP
    // servers and a wider sandbox would be set), no rules files, nothing saved.
    // `-` reads the question from standard input.
    Tool {
        id: "codex",
        program: "codex",
        label: "Codex",
        default_model: None,
        args: &[
            Arg::Lit("exec"),
            Arg::Lit("--skip-git-repo-check"),
            Arg::Lit("--sandbox"),
            Arg::Lit("read-only"),
            Arg::Lit("--ignore-user-config"),
            Arg::Lit("--ignore-rules"),
            Arg::Lit("--ephemeral"),
            Arg::Model("--model"),
            Arg::Lit("-"),
        ],
        files: &[],
        stdin: Stdin::WithSystem,
        env_remove: &[],
        system_policy_dir: None,
        output: Output::Plain,
        signature: None,
    },
    // An admin-tier policy denies every tool, built-in or MCP, whatever the user
    // saved as "always allow". Not `--approval-mode plan`: headless, it switches to
    // auto-approve when the plan is done. `-e none` loads no extension. The
    // question comes on standard input; `-p` is appended to it. The policy is
    // ignored when the machine has its own system policy files, so Gemini is
    // not offered then.
    Tool {
        id: "gemini",
        program: "gemini",
        label: "Gemini",
        default_model: None,
        args: &[
            Arg::Lit("--approval-mode"),
            Arg::Lit("default"),
            Arg::Lit("--extensions"),
            Arg::Lit("none"),
            Arg::WorkFile {
                flag: "--admin-policy",
                name: "deny-all.toml",
                joined: false,
            },
            Arg::Model("--model"),
            Arg::Lit("-p"),
            Arg::SystemPrompt,
        ],
        files: &[("deny-all.toml", FileBody::Text(GEMINI_POLICY))],
        stdin: Stdin::Question,
        env_remove: &[],
        system_policy_dir: Some("/etc/gemini-cli/policies"),
        output: Output::Plain,
        signature: None,
    },
    // xAI's Grok Build. Its headless mode does not read standard input, so the
    // question is a file in the working folder. `--deny=*` is a rule matching every
    // tool, and a deny rule wins over everything; `--tools` also leaves only
    // the file reader. Other programs are also called `grok`, so `--single` in
    // `--help` must confirm it.
    Tool {
        id: "grok",
        program: "grok",
        label: "Grok",
        default_model: None,
        args: &[
            Arg::Lit("--tools=read_file"),
            Arg::Lit("--deny=*"),
            Arg::ModelJoined("--model"),
            Arg::WorkFile {
                flag: "--prompt-file",
                name: "question.txt",
                joined: true,
            },
        ],
        files: &[("question.txt", FileBody::Question)],
        stdin: Stdin::No,
        env_remove: &[],
        system_policy_dir: None,
        output: Output::Plain,
        signature: Some("--single"),
    },
    // Safe mode loads no MCP server and none of the user's permission rules; plan
    // mode runs nothing that writes; the exclusions remove the write tools;
    // a budget of zero tool calls stops the rest.
    Tool {
        id: "qwen",
        program: "qwen",
        label: "Qwen Code",
        default_model: None,
        args: &[
            Arg::Lit("--safe-mode"),
            Arg::Lit("--approval-mode=plan"),
            Arg::Lit("--exclude-tools=shell,write,edit"),
            Arg::Lit("--max-tool-calls"),
            Arg::Lit("0"),
            Arg::ModelJoined("--model"),
        ],
        files: &[],
        stdin: Stdin::WithSystem,
        env_remove: &[],
        system_policy_dir: None,
        output: Output::Plain,
        signature: None,
    },
    // `--available-tools` leaves the model only the file viewer, which a deny
    // rule then blocks, as it does for the other kinds; it also leaves out every
    // MCP server's tools, and `--disable-builtin-mcps` the built-in ones. Deny
    // rules apply even when COPILOT_ALLOW_ALL is set; it is removed anyway.
    // `--available-tools` in `--help` tells it from other programs named `copilot`
    // and from versions without the restriction.
    Tool {
        id: "copilot",
        program: "copilot",
        label: "GitHub Copilot",
        default_model: None,
        args: &[
            Arg::Lit("--silent"),
            Arg::Lit("--no-ask-user"),
            Arg::Lit("--no-custom-instructions"),
            Arg::Lit("--disable-builtin-mcps"),
            Arg::Lit("--available-tools=view"),
            Arg::Lit("--deny-tool=read"),
            Arg::Lit("--deny-tool=shell"),
            Arg::Lit("--deny-tool=write"),
            Arg::Lit("--deny-tool=url"),
            Arg::Lit("--deny-tool=memory"),
            Arg::ModelJoined("--model"),
        ],
        files: &[],
        stdin: Stdin::WithSystem,
        env_remove: &["COPILOT_ALLOW_ALL"],
        system_policy_dir: None,
        output: Output::Plain,
        signature: Some("--available-tools"),
    },
    // `--enabled-tools` leaves only the file reader in programmatic mode (MCP
    // tools are filtered by it too), so a per-tool "always" in the user's config
    // cannot bring back a shell or an editor; the "ask" policy denies any call
    // that would need approval. `-p` without text reads the question from standard
    // input. `--enabled-tools` in `--help` tells it from other programs named `vibe`.
    Tool {
        id: "vibe",
        program: "vibe",
        label: "Mistral Vibe",
        default_model: None,
        args: &[
            Arg::Lit("--enabled-tools=read_file"),
            Arg::Lit("--approval-policy=ask"),
            Arg::ModelJoined("--model"),
            Arg::Lit("-p"),
        ],
        files: &[],
        stdin: Stdin::WithSystem,
        env_remove: &[],
        system_policy_dir: None,
        output: Output::Plain,
        signature: Some("--enabled-tools"),
    },
];

impl Tool {
    pub fn by_id(id: &str) -> Option<&'static Tool> {
        TOOLS.iter().find(|t| t.id == id)
    }

    /// The files to put in the working folder for one question.
    pub fn work_files(&self, prompt: &str) -> Vec<(&'static str, String)> {
        self.files
            .iter()
            .map(|(name, body)| {
                let text = match body {
                    FileBody::Text(t) => (*t).to_string(),
                    FileBody::Question => format!("{SYSTEM_PROMPT}\n\n{prompt}"),
                };
                (*name, text)
            })
            .collect()
    }

    /// The text for the tool's standard input, if the question goes there.
    pub fn stdin_text(&self, prompt: &str) -> Option<String> {
        match self.stdin {
            Stdin::No => None,
            Stdin::Question => Some(prompt.to_string()),
            Stdin::WithSystem => Some(format!("{SYSTEM_PROMPT}\n\n{prompt}")),
        }
    }

    /// Whether the machine's own policy files override this tool's restrictions.
    pub fn blocked(&self) -> bool {
        self.system_policy_dir
            .is_some_and(|d| has_toml(Path::new(d)))
    }

    /// The command line for one question, program first. `dir` is the working
    /// folder the files of [`Tool::work_files`] are written to.
    pub fn argv(&self, prompt: &str, model: Option<&str>, dir: &Path) -> Vec<String> {
        let model = model.or(self.default_model);
        let mut v: Vec<String> = vec![self.program.into()];
        for arg in self.args {
            match *arg {
                Arg::Lit(s) => v.push(s.into()),
                Arg::Model(flag) => {
                    if let Some(m) = model {
                        v.extend([flag.into(), m.into()]);
                    }
                }
                Arg::ModelJoined(flag) => {
                    if let Some(m) = model {
                        v.push(format!("{flag}={m}"));
                    }
                }
                Arg::SystemPrompt => v.push(SYSTEM_PROMPT.into()),
                Arg::WorkFile { flag, name, joined } => {
                    let path = dir.join(name).to_string_lossy().into_owned();
                    if joined {
                        v.push(format!("{flag}={path}"));
                    } else {
                        v.extend([flag.into(), path]);
                    }
                }
                Arg::Question {
                    flag,
                    joined,
                    system,
                } => {
                    let text = if system {
                        format!("{SYSTEM_PROMPT}\n\n{prompt}")
                    } else {
                        prompt.to_string()
                    };
                    match (flag, joined) {
                        (Some(f), true) => v.push(format!("{f}={text}")),
                        (Some(f), false) => v.extend([f.into(), text]),
                        (None, _) => v.push(text),
                    }
                }
            }
        }
        v
    }
}

/// The tools whose program is on `PATH`, in preference order. Tools with a
/// signature are left out: [`confirmed`] decides on those.
pub fn installed() -> Vec<&'static Tool> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
    installed_without_signature(&dirs)
}

fn installed_without_signature(dirs: &[PathBuf]) -> Vec<&'static Tool> {
    installed_in(dirs)
        .into_iter()
        .filter(|t| t.signature.is_none())
        .collect()
}

pub fn installed_in(dirs: &[PathBuf]) -> Vec<&'static Tool> {
    TOOLS
        .iter()
        .filter(|t| dirs.iter().any(|d| is_executable(&d.join(t.program))))
        .filter(|t| !t.blocked())
        .collect()
}

fn has_toml(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut it| {
        it.any(|e| e.is_ok_and(|e| e.path().extension().is_some_and(|x| x == "toml")))
    })
}

pub fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Whether the program on `PATH` is this tool and not a namesake: runs
/// `program --help` and looks for the signature. Always true without one.
pub async fn confirmed(tool: &Tool, dirs: &[PathBuf]) -> bool {
    let Some(sig) = tool.signature else {
        return true;
    };
    let program = dirs
        .iter()
        .map(|d| d.join(tool.program))
        .find(|p| is_executable(p))
        .unwrap_or_else(|| PathBuf::from(tool.program));
    let run = tokio::process::Command::new(program)
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(std::time::Duration::from_secs(3), run).await {
        Ok(Ok(out)) => {
            String::from_utf8_lossy(&out.stdout).contains(sig)
                || String::from_utf8_lossy(&out.stderr).contains(sig)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(id: &str) -> &'static Tool {
        Tool::by_id(id).unwrap()
    }

    const SYS: &str = SYSTEM_PROMPT;
    fn w() -> &'static Path {
        Path::new("/w")
    }

    #[test]
    fn claude_runs_without_settings_tools_or_a_saved_session_and_streams() {
        let argv = tool("claude").argv("capital of France?", None, w());
        let has = |a: &str| argv.iter().any(|x| x == a);
        assert_eq!(argv[0], "claude");
        assert!(has("-p") && has("--no-session-persistence") && has("--strict-mcp-config"));
        let after = |flag: &str| argv[argv.iter().position(|x| x == flag).unwrap() + 1].clone();
        assert_eq!(after("--setting-sources"), "");
        assert_eq!(after("--tools"), "");
        assert_eq!(after("--output-format"), "stream-json");
        assert_eq!(after("--model"), "haiku");
        assert_eq!(after("--system-prompt"), SYS);
        assert_eq!(argv.last().unwrap(), "capital of France?");
    }

    #[test]
    fn a_chosen_model_replaces_the_default() {
        let argv = tool("claude").argv("q", Some("opus"), w());
        let at = argv.iter().position(|x| x == "--model").unwrap();
        assert_eq!(argv[at + 1], "opus");
        assert_eq!(argv.iter().filter(|x| *x == "--model").count(), 1);
        assert!(
            !tool("gemini")
                .argv("q", None, w())
                .contains(&"--model".to_string())
        );
    }

    #[test]
    fn a_question_that_looks_like_a_flag_stays_the_question() {
        let argv = tool("claude").argv("--help me", None, w());
        let n = argv.len();
        assert_eq!(
            (argv[n - 2].as_str(), argv[n - 1].as_str()),
            ("--", "--help me")
        );
        // The others never put it on the command line at all.
        let qwen = tool("qwen");
        assert!(
            !qwen
                .argv("--yolo", None, w())
                .iter()
                .any(|a| a.contains("yolo"))
        );
        assert_eq!(qwen.stdin_text("--yolo"), Some(format!("{SYS}\n\n--yolo")));
    }

    /// Tool, model, expected command line, expected stdin.
    type Case<'a> = (&'a str, Option<&'a str>, Vec<String>, Option<String>);

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn each_tool_gets_its_command_line_and_its_question_where_it_belongs() {
        let with_system = format!("{SYS}\n\nwhy?");
        let cases: [Case; 6] = [
            (
                "codex",
                Some("gpt-x"),
                strings(&[
                    "codex",
                    "exec",
                    "--skip-git-repo-check",
                    "--sandbox",
                    "read-only",
                    "--ignore-user-config",
                    "--ignore-rules",
                    "--ephemeral",
                    "--model",
                    "gpt-x",
                    "-",
                ]),
                Some(with_system.clone()),
            ),
            (
                "gemini",
                None,
                strings(&[
                    "gemini",
                    "--approval-mode",
                    "default",
                    "--extensions",
                    "none",
                    "--admin-policy",
                    "/w/deny-all.toml",
                    "-p",
                    SYS,
                ]),
                Some("why?".into()),
            ),
            (
                "grok",
                Some("grok-4.6"),
                strings(&[
                    "grok",
                    "--tools=read_file",
                    "--deny=*",
                    "--model=grok-4.6",
                    "--prompt-file=/w/question.txt",
                ]),
                None,
            ),
            (
                "qwen",
                None,
                strings(&[
                    "qwen",
                    "--safe-mode",
                    "--approval-mode=plan",
                    "--exclude-tools=shell,write,edit",
                    "--max-tool-calls",
                    "0",
                ]),
                Some(with_system.clone()),
            ),
            (
                "copilot",
                Some("m"),
                strings(&[
                    "copilot",
                    "--silent",
                    "--no-ask-user",
                    "--no-custom-instructions",
                    "--disable-builtin-mcps",
                    "--available-tools=view",
                    "--deny-tool=read",
                    "--deny-tool=shell",
                    "--deny-tool=write",
                    "--deny-tool=url",
                    "--deny-tool=memory",
                    "--model=m",
                ]),
                Some(with_system.clone()),
            ),
            (
                "vibe",
                None,
                strings(&[
                    "vibe",
                    "--enabled-tools=read_file",
                    "--approval-policy=ask",
                    "-p",
                ]),
                Some(with_system),
            ),
        ];
        for (id, model, want, stdin) in cases {
            assert_eq!(tool(id).argv("why?", model, w()), want, "{id}");
            assert_eq!(tool(id).stdin_text("why?"), stdin, "{id} stdin");
        }
    }

    #[test]
    fn a_question_never_appears_on_the_command_line_of_a_tool_that_reads_standard_input() {
        let secret = "hunter2 is the password";
        for t in TOOLS.iter().filter(|t| t.stdin != Stdin::No) {
            let argv = t.argv(secret, None, w());
            assert!(argv.iter().all(|a| !a.contains(secret)), "{}", t.id);
        }
        let grok = tool("grok");
        assert!(
            grok.argv(secret, None, w())
                .iter()
                .all(|a| !a.contains(secret))
        );
        let files = grok.work_files(secret);
        assert_eq!(files, [("question.txt", format!("{SYS}\n\n{secret}"))]);
    }

    #[test]
    fn gemini_denies_every_tool_through_an_admin_policy_and_never_plans() {
        let gemini = tool("gemini");
        let files = gemini.work_files("q");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].0, "deny-all.toml");
        assert_eq!(
            files[0].1,
            "[[rule]]\ntoolName = \"*\"\ndecision = \"deny\"\npriority = 999\n"
        );
        let argv = gemini.argv("q", None, w());
        assert!(!argv.iter().any(|a| a == "plan" || a.contains("yolo")));
    }

    #[test]
    fn a_tool_is_not_offered_when_the_machine_has_its_own_policy_files() {
        let dir = std::env::temp_dir().join(format!("sextant-ai-pol-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!has_toml(&dir));
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        assert!(!has_toml(&dir));
        std::fs::write(dir.join("admin.toml"), "x").unwrap();
        assert!(has_toml(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(!has_toml(&dir));
    }

    #[test]
    fn every_tool_has_a_unique_id_and_program() {
        for (i, a) in TOOLS.iter().enumerate() {
            for b in &TOOLS[i + 1..] {
                assert_ne!(a.id, b.id);
                assert_ne!(a.program, b.program);
            }
        }
        let order: Vec<_> = TOOLS.iter().map(|t| t.id).collect();
        assert_eq!(order[..3], ["claude", "codex", "gemini"], "Automatic order");
    }

    fn dir_with(names: &[(&str, u32)], tag: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("sextant-ai-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, mode) in names {
            let p = dir.join(name);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(*mode)).unwrap();
        }
        dir
    }

    #[test]
    fn only_installed_tools_are_offered_in_preference_order() {
        let dir = dir_with(
            &[("qwen", 0o755), ("gemini", 0o755), ("claude", 0o644)],
            "inst",
        );
        let found: Vec<_> = installed_in(std::slice::from_ref(&dir))
            .iter()
            .map(|t| t.id)
            .collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, ["gemini", "qwen"]);
    }

    #[test]
    fn a_tool_that_needs_its_help_text_checked_is_not_offered_before_the_check() {
        let dir = dir_with(
            &[("grok", 0o755), ("claude", 0o755), ("copilot", 0o755)],
            "unchecked",
        );
        let quick: Vec<_> = installed_without_signature(std::slice::from_ref(&dir))
            .iter()
            .map(|t| t.id)
            .collect();
        let all: Vec<_> = installed_in(std::slice::from_ref(&dir))
            .iter()
            .map(|t| t.id)
            .collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(quick, ["claude"]);
        assert_eq!(all, ["claude", "grok", "copilot"]);
    }

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn a_namesake_without_the_signature_is_not_the_tool() {
        let dir = std::env::temp_dir().join(format!("sextant-ai-sig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake = |name: &str, body: &str| {
            crate::test_util::write_script(&dir.join(name), body);
        };
        // Two programs called by the tool's name, one with the signature in its help.
        fake("grok-real", "echo 'Usage: grok [-p, --single <PROMPT>]'");
        fake("grok-other", "echo 'Usage: grok [-p, --prompt <TEXT>]'");
        let probe = |program: &str| Tool {
            id: "x",
            program: Box::leak(
                dir.join(program)
                    .to_string_lossy()
                    .into_owned()
                    .into_boxed_str(),
            ),
            label: "X",
            default_model: None,
            args: &[],
            files: &[],
            stdin: Stdin::No,
            env_remove: &[],
            system_policy_dir: None,
            output: Output::Plain,
            signature: Some("--single"),
        };
        assert!(block(confirmed(&probe("grok-real"), &[])));
        assert!(!block(confirmed(&probe("grok-other"), &[])));
        assert!(!block(confirmed(&probe("missing"), &[])));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
