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

#[derive(Debug, PartialEq, Eq)]
pub struct Tool {
    /// The stored name; never changes.
    pub id: &'static str,
    pub program: &'static str,
    pub label: &'static str,
    /// The model used when settings name none.
    pub default_model: Option<&'static str>,
    pub args: &'static [Arg],
    pub output: Output,
    /// Text that `program --help` prints for this tool and not for an unrelated
    /// program of the same name. A tool with one is offered only once found.
    pub signature: Option<&'static str>,
}

/// In preference order: Automatic takes the first one installed.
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
            Arg::Lit("--tools"),
            Arg::Lit(""),
            Arg::Lit("--strict-mcp-config"),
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
        output: Output::ClaudeJson,
        signature: None,
    },
    Tool {
        id: "codex",
        program: "codex",
        label: "Codex",
        default_model: None,
        args: &[
            Arg::Lit("exec"),
            Arg::Lit("--skip-git-repo-check"),
            Arg::Model("--model"),
            question(None, false, true),
        ],
        output: Output::Plain,
        signature: None,
    },
    Tool {
        id: "gemini",
        program: "gemini",
        label: "Gemini",
        default_model: None,
        args: &[Arg::Model("--model"), question(Some("-p"), false, true)],
        output: Output::Plain,
        signature: None,
    },
    // xAI's Grok Build. `--tools` is a headless-only allowlist; these three are
    // the read-only example in its headless guide. Other programs are also
    // called `grok`, so `--single` in `--help` must confirm it.
    Tool {
        id: "grok",
        program: "grok",
        label: "Grok",
        default_model: None,
        args: &[
            Arg::Lit("--tools=read_file,grep,list_dir"),
            Arg::ModelJoined("--model"),
            question(Some("--single"), true, true),
        ],
        output: Output::Plain,
        signature: Some("--single"),
    },
    // Plan mode is read-only and the exclusions remove the write tools. Safe
    // mode drops the user's own permission rules, which could allow them again.
    Tool {
        id: "qwen",
        program: "qwen",
        label: "Qwen Code",
        default_model: None,
        args: &[
            Arg::Lit("--safe-mode"),
            Arg::Lit("--approval-mode=plan"),
            Arg::Lit("--exclude-tools=shell,write,edit"),
            Arg::ModelJoined("--model"),
            question(Some("--prompt"), true, true),
        ],
        output: Output::Plain,
        signature: None,
    },
    // Deny rules win over any allow rule; each kind is denied outright.
    Tool {
        id: "copilot",
        program: "copilot",
        label: "GitHub Copilot",
        default_model: None,
        args: &[
            Arg::Lit("--silent"),
            Arg::Lit("--no-ask-user"),
            Arg::Lit("--no-custom-instructions"),
            Arg::Lit("--deny-tool=shell"),
            Arg::Lit("--deny-tool=write"),
            Arg::Lit("--deny-tool=url"),
            Arg::Lit("--deny-tool=memory"),
            Arg::ModelJoined("--model"),
            question(Some("--prompt"), true, true),
        ],
        output: Output::Plain,
        signature: None,
    },
    // `--enabled-tools` leaves only the file reader in programmatic mode, so a
    // per-tool "always" in the user's config cannot bring back a shell or an
    // editor; the "ask" policy denies any call that would need approval.
    Tool {
        id: "vibe",
        program: "vibe",
        label: "Mistral Vibe",
        default_model: None,
        args: &[
            Arg::Lit("--enabled-tools=read_file"),
            Arg::Lit("--approval-policy=ask"),
            Arg::ModelJoined("--model"),
            question(Some("--prompt"), true, true),
        ],
        output: Output::Plain,
        signature: None,
    },
];

impl Tool {
    pub fn by_id(id: &str) -> Option<&'static Tool> {
        TOOLS.iter().find(|t| t.id == id)
    }

    /// The command line for one question, program first.
    pub fn argv(&self, prompt: &str, model: Option<&str>) -> Vec<String> {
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
    installed_in(&dirs)
        .into_iter()
        .filter(|t| t.signature.is_none())
        .collect()
}

pub fn installed_in(dirs: &[PathBuf]) -> Vec<&'static Tool> {
    TOOLS
        .iter()
        .filter(|t| dirs.iter().any(|d| is_executable(&d.join(t.program))))
        .collect()
}

pub fn is_executable(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Whether the program on `PATH` is this tool and not a namesake: runs
/// `program --help` and looks for the signature. Always true without one.
pub async fn confirmed(tool: &Tool) -> bool {
    let Some(sig) = tool.signature else {
        return true;
    };
    let run = tokio::process::Command::new(tool.program)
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

    #[test]
    fn claude_runs_without_settings_tools_or_a_saved_session_and_streams() {
        let argv = tool("claude").argv("capital of France?", None);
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
        let argv = tool("claude").argv("q", Some("opus"));
        let at = argv.iter().position(|x| x == "--model").unwrap();
        assert_eq!(argv[at + 1], "opus");
        assert_eq!(argv.iter().filter(|x| *x == "--model").count(), 1);
        assert!(
            !tool("gemini")
                .argv("q", None)
                .contains(&"--model".to_string())
        );
    }

    #[test]
    fn a_question_that_looks_like_a_flag_stays_the_question() {
        let argv = tool("claude").argv("--help me", None);
        let n = argv.len();
        assert_eq!(
            (argv[n - 2].as_str(), argv[n - 1].as_str()),
            ("--", "--help me")
        );
        // The others carry it inside a joined flag or after their prompt flag.
        assert_eq!(
            tool("qwen").argv("--yolo", None).last().unwrap(),
            &format!("--prompt={SYS}\n\n--yolo")
        );
    }

    #[test]
    fn each_tool_gets_its_documented_command_line() {
        let q = format!("{SYS}\n\nwhy?");
        let cases: [(&str, Option<&str>, Vec<String>); 6] = [
            (
                "codex",
                Some("gpt-x"),
                vec![
                    "codex",
                    "exec",
                    "--skip-git-repo-check",
                    "--model",
                    "gpt-x",
                    &q,
                ]
                .into_iter()
                .map(String::from)
                .collect(),
            ),
            (
                "gemini",
                None,
                ["gemini", "-p", &q].map(String::from).to_vec(),
            ),
            (
                "grok",
                Some("grok-4.6"),
                [
                    "grok",
                    "--tools=read_file,grep,list_dir",
                    "--model=grok-4.6",
                    &format!("--single={q}"),
                ]
                .map(String::from)
                .to_vec(),
            ),
            (
                "qwen",
                None,
                [
                    "qwen",
                    "--safe-mode",
                    "--approval-mode=plan",
                    "--exclude-tools=shell,write,edit",
                    &format!("--prompt={q}"),
                ]
                .map(String::from)
                .to_vec(),
            ),
            (
                "copilot",
                Some("m"),
                [
                    "copilot",
                    "--silent",
                    "--no-ask-user",
                    "--no-custom-instructions",
                    "--deny-tool=shell",
                    "--deny-tool=write",
                    "--deny-tool=url",
                    "--deny-tool=memory",
                    "--model=m",
                    &format!("--prompt={q}"),
                ]
                .map(String::from)
                .to_vec(),
            ),
            (
                "vibe",
                None,
                [
                    "vibe",
                    "--enabled-tools=read_file",
                    "--approval-policy=ask",
                    &format!("--prompt={q}"),
                ]
                .map(String::from)
                .to_vec(),
            ),
        ];
        for (id, model, want) in cases {
            assert_eq!(tool(id).argv("why?", model), want, "{id}");
        }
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
            output: Output::Plain,
            signature: Some("--single"),
        };
        assert!(block(confirmed(&probe("grok-real"))));
        assert!(!block(confirmed(&probe("grok-other"))));
        assert!(!block(confirmed(&probe("missing"))));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
