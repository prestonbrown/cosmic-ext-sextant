//! "Another command": a program and arguments the user typed, with `{prompt}`
//! and `{model}` as placeholders. It is split into words once and run directly,
//! never through a shell.

/// A parsed command template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    words: Vec<String>,
}

/// What running a template needs: the words, and the text for standard input
/// when the template has no `{prompt}`.
#[derive(Debug, PartialEq, Eq)]
pub struct Command {
    pub argv: Vec<String>,
    pub stdin: Option<String>,
}

const PROMPT: &str = "{prompt}";
const MODEL: &str = "{model}";

impl Template {
    /// Splits `text` into words, with single and double quotes and backslashes
    /// as in a shell, but nothing else: no variables, globs or pipes.
    pub fn parse(text: &str) -> Result<Template, String> {
        let words = shlex::split(text).ok_or("A quote is not closed.")?;
        match words.first() {
            None => Err("Type a program to run.".into()),
            Some(p) if p.contains(PROMPT) || p.contains(MODEL) => {
                Err("The program's name cannot be a placeholder.".into())
            }
            Some(_) => Ok(Template { words }),
        }
    }

    pub fn program(&self) -> &str {
        &self.words[0]
    }

    pub fn has_prompt(&self) -> bool {
        self.words.iter().any(|w| w.contains(PROMPT))
    }

    /// The command for one question. Each placeholder is replaced inside its
    /// word and the result is never split again, so the question is one argument
    /// whatever it holds. A word with `{model}` is left out when no model is
    /// set, with the flag in front of it when the word is `{model}` alone.
    pub fn command(&self, prompt: &str, model: Option<&str>) -> Command {
        let mut argv: Vec<String> = Vec::new();
        for (i, word) in self.words.iter().enumerate() {
            if word.contains(MODEL) && model.is_none() {
                if i > 1 && word == MODEL && argv.last().is_some_and(|w| w.starts_with('-')) {
                    argv.pop();
                }
                continue;
            }
            argv.push(expand(word, prompt, model.unwrap_or("")));
        }
        Command {
            argv,
            stdin: (!self.has_prompt()).then(|| prompt.to_string()),
        }
    }
}

/// The program to start for `program` as typed: "~/" is the home folder, and a
/// path that is neither absolute nor a bare name is refused, since it would be
/// read from a folder the question does not run in.
pub fn program_path(program: &str) -> Result<String, String> {
    if let Some(rest) = program.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return Ok(format!(
                "{}/{rest}",
                home.to_string_lossy().trim_end_matches('/')
            ));
        }
    }
    if program.contains('/') && !program.starts_with('/') {
        return Err(format!(
            "{program} is a relative path. Use the full path, or a name on PATH."
        ));
    }
    Ok(program.to_string())
}

/// Replaces the placeholders in one word in a single pass, so text that came
/// from the question or the model is never read as a placeholder.
fn expand(word: &str, prompt: &str, model: &str) -> String {
    let mut out = String::with_capacity(word.len() + prompt.len());
    let mut rest = word;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(r) = rest.strip_prefix(PROMPT) {
            out.push_str(prompt);
            rest = r;
        } else if let Some(r) = rest.strip_prefix(MODEL) {
            out.push_str(model);
            rest = r;
        } else {
            out.push('{');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(template: &str, prompt: &str, model: Option<&str>) -> Command {
        Template::parse(template).unwrap().command(prompt, model)
    }

    #[test]
    fn the_question_is_one_argument_whatever_it_holds() {
        for q in [
            "--help me",
            "say \"hi\" and 'bye'",
            "a b  c",
            "$(date) `x` ; ls | wc",
        ] {
            let c = cmd("ask -m fast {prompt}", q, None);
            assert_eq!(c.argv, ["ask", "-m", "fast", q], "{q}");
            assert_eq!(c.stdin, None);
        }
    }

    #[test]
    fn a_placeholder_inside_a_word_is_replaced_in_place() {
        let c = cmd(
            "tool --prompt={prompt} --model={model}",
            "why?",
            Some("big"),
        );
        assert_eq!(c.argv, ["tool", "--prompt=why?", "--model=big"]);
    }

    #[test]
    fn text_in_the_question_is_never_read_as_a_placeholder() {
        let c = cmd("tool {prompt}", "what is {model} and {prompt}?", Some("m"));
        assert_eq!(c.argv, ["tool", "what is {model} and {prompt}?"]);
    }

    #[test]
    fn without_a_prompt_placeholder_the_question_goes_to_standard_input() {
        let c = cmd("llm -m {model}", "why?", Some("small"));
        assert_eq!(c.argv, ["llm", "-m", "small"]);
        assert_eq!(c.stdin.as_deref(), Some("why?"));
    }

    #[test]
    fn a_model_flag_goes_with_its_missing_model() {
        assert_eq!(cmd("t -m {model} {prompt}", "q", None).argv, ["t", "q"]);
        assert_eq!(
            cmd("t --model={model} {prompt}", "q", None).argv,
            ["t", "q"]
        );
        assert_eq!(cmd("t {model} {prompt}", "q", None).argv, ["t", "q"]);
        // Not a flag in front: nothing else is dropped.
        assert_eq!(
            cmd("t go {model} {prompt}", "q", None).argv,
            ["t", "go", "q"]
        );
    }

    #[test]
    fn quotes_group_words_and_bad_input_is_explained() {
        let t = Template::parse("my-ai --system 'be brief, please' {prompt}").unwrap();
        assert_eq!(t.program(), "my-ai");
        assert_eq!(
            t.command("q", None).argv,
            ["my-ai", "--system", "be brief, please", "q"]
        );
        assert_eq!(Template::parse("   "), Err("Type a program to run.".into()));
        assert_eq!(
            Template::parse("ai 'oops"),
            Err("A quote is not closed.".into())
        );
        assert!(Template::parse("{prompt} x").is_err());
    }

    #[test]
    fn a_program_path_is_home_expanded_absolute_or_a_bare_name() {
        let home = std::env::var("HOME").unwrap();
        assert_eq!(program_path("~/bin/x").unwrap(), format!("{home}/bin/x"));
        assert_eq!(program_path("/usr/bin/x").unwrap(), "/usr/bin/x");
        assert_eq!(program_path("x").unwrap(), "x");
        assert!(program_path("bin/x").unwrap_err().contains("relative path"));
        assert!(program_path("./x").is_err());
    }
}
