# Ask AI tools

Sextant runs a tool you are already signed in to. It never reads their sign-in files, and
it has no API keys of its own. Tools are found on `PATH`. **Automatic** takes the first one
installed, in this order, then a local Ollama model.

**What is sent.** Your question and one fixed line asking for a short plain answer, only
after you press Enter. Sextant sends nothing else. What a tool then sends on to its
provider is the tool's own doing.

**Where it runs.** Each question starts in a new, empty folder under
`$XDG_RUNTIME_DIR/cosmic-ext-sextant-ask/` (readable by you alone), removed afterwards.
There is no project to read, so no project instruction files apply and no folder listing
goes into the request.

**What each tool is prevented from doing.** The flags below come from each tool's own
documentation and source. If a tool's documentation does not
show that a question cannot change files or reach its MCP servers, the tool is not in the
list; "Another command" can still run it.

| Tool | Question goes by | Limits set | Still possible |
|---|---|---|---|
| Claude (`claude`) | command line, so other users can see it in the process list while it runs | no built-in tools, no MCP servers, no settings files, no slash commands, no saved session | nothing beyond the model's answer |
| Codex (`codex exec`) | standard input | read-only sandbox; your config file (where MCP servers are set) and rules files ignored; nothing saved | reads files its sandbox allows; your default model and provider in its config are ignored; its own global instruction files may still load |
| Gemini (`gemini`) | standard input | every tool denied by a policy file written for the question; no extensions; default approval mode | its global memory files may still load; `@path` in a question sends that file |
| Grok (`grok`, xAI Grok Build) | a file in the working folder | only the file reader offered, and a rule denying every tool | its global files may still load |
| Qwen Code (`qwen`) | standard input | safe mode (no MCP servers, your permission rules ignored), plan mode, shell, write and edit removed, zero tool calls | its documentation says safe mode keeps the other built-in tools and a zero budget "limits tool execution", so it may still read files or fetch pages |
| GitHub Copilot (`copilot`) | standard input | only the file viewer offered, with read, shell, write, URL and memory denied; no MCP servers, built-in ones included; no custom instructions | `@name` in a question includes that file |
| Mistral Vibe (`vibe`) | standard input | only the file reader enabled; the "ask" policy denies any call needing approval | the file reader can read any file you can |

- Sextant does not turn off session history for Qwen Code, Copilot, Vibe and Grok.
- Gemini is not offered when `/etc/gemini-cli/policies` holds `.toml` files: Gemini then
  ignores the policy Sextant gives it. With Gemini's Folder Trust setting on, Gemini
  refuses to run in the new folder, and the answer panel shows its message.
- Other programs are also called `grok`, `copilot` and `vibe`. Sextant offers each only
  when its `--help` mentions `--single`, `--available-tools` or `--enabled-tools`, the
  options Sextant relies on. A version without them is not offered.
- A tool starts with the launcher's whole environment, since it needs it to sign in. That
  includes variables meant for other services. Copilot does not get `COPILOT_ALLOW_ALL`.
- An answer is cut at 256 KB ("The answer was too long"). When an answer is dismissed, or
  Sextant quits, the tool and anything it started are told to stop, and killed half a
  second later if they are still running.
- Sextant does not restrict what a tool does beyond the flags above.
- **Ollama.** If Ollama is running on this computer with models installed, it appears in
  Settings; pick a model. The row reads "Ask llama3.2, on this computer". Models that
  Ollama runs in its own cloud are not listed. Only the default address `127.0.0.1:11434`
  is contacted, with no proxy, and a redirect is never followed.
- **Another command.** In Settings choose "Another command", give a name and a command such
  as `my-ai --model {model} -- {prompt}`. It is split into words once and run directly,
  never through a shell, so the question is one argument whatever it contains. A question
  that starts with `-` is read as an option unless the command has `--` before `{prompt}`.
  With `{prompt}` the question is on the command line (visible to other users, and limited
  to about 128 KB); without it the question goes to standard input. `{model}` is the Model
  box; with no model the word is dropped, and the flag before it too. A program is a name
  on `PATH`, a full path, or `~/` followed by a path. **Check** sends one short test
  question and says "Not found", "No answer" or what it answered. Sextant does not
  restrict what your command does.
- **Your own API key.** In Settings choose "Your own API key", pick OpenAI-compatible or
  Anthropic, and fill in the address, the model and the key. OpenAI-compatible means
  `{address}/chat/completions` with a bearer key (OpenAI, OpenRouter, LM Studio, vLLM and
  others); an address with no path gets `/v1`. Anthropic uses `{address}/v1/messages`. The
  key is typed after **Add…** on the API key row (Enter or **Save**) and kept in the Secret
  Service keyring (GNOME Keyring, KeePassXC), never in a settings file or a log. **Remove**
  takes it out, with Undo. It is saved for
  one address: change the address and Sextant asks for that address's key instead of
  sending the old one. The answer streams in. Addresses must start with `https://`;
  `http://` works only for this computer (`localhost`, `127.0.0.1`, `[::1]`). Redirects are
  never followed. `HTTPS_PROXY` and the other proxy variables apply to remote addresses.
  Certificates are checked against the system's authorities (`SSL_CERT_FILE` or the usual
  bundle files), then a bundled list, so a gateway with a private CA works once the CA is
  installed. Addresses with a query (`?api-version=`, as Azure OpenAI uses) are not supported.
  The keyring session is encrypted when the keyring allows it. An answer that stops at the
  model's length limit says so.
  Every failure is one line: key refused, address or model not found, too many requests,
  no network, keyring locked or missing. Sextant never opens the keyring's own unlock
  prompt; unlock the keyring and ask again. Automatic never chooses this: questions leave
  the computer only when you choose it.
- Each tool keeps its own model. Changing the tool in Settings does not carry the Model
  box across.
