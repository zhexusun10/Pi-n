//! Leads for project paths that a bash command may have written.
//!
//! Bash is opaque: `sed -i`, redirects, formatters and interpreter scripts
//! change files without a `write`/`edit` tool call. These helpers only *name*
//! paths the same command mentions. They never claim a change; `bash_verify`
//! keeps a lead only when the baseline comparison shows the path really
//! differs, so unrelated edits by another agent or the user stay unattributed.

#[derive(Default)]
pub(super) struct Stage<'a> {
    pub text: &'a str,
    pub words: Vec<String>,
    pub outputs: Vec<String>,
    pub plain_globs: Vec<usize>,
    pub ends_with_or: bool,
}

pub(super) fn is_shell_blank(character: char) -> bool {
    matches!(character, ' ' | '\t')
}

#[derive(Clone, Copy)]
enum Redirect {
    Output,
    Input,
    Heredoc,
}

/// Extract literal words and redirections from one command line. This names
/// candidates only; control flow and shell expansions still need verification.
pub(super) fn scan_line(line: &str) -> (Vec<Stage<'_>>, Vec<String>) {
    let mut stages = Vec::new();
    let mut heredocs = Vec::new();
    let mut stage = Stage::default();
    let mut redirect = None;
    let mut word = String::new();
    let mut started = false;
    let mut plain = true;
    let mut quote = None;
    let mut chars = line.char_indices().peekable();
    let mut stage_start = 0;
    let mut stage_end = line.len();
    let take = |chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>, c| {
        chars.next_if(|&(_, next)| next == c).is_some()
    };

    let finish_word = |stage: &mut Stage<'_>,
                       heredocs: &mut Vec<String>,
                       redirect: &mut Option<Redirect>,
                       word: &mut String,
                       plain: bool| {
        let word = std::mem::take(word);
        match redirect.take() {
            Some(Redirect::Output) => stage.outputs.push(word),
            Some(Redirect::Input) => {}
            Some(Redirect::Heredoc) => heredocs.push(word),
            None => {
                if plain && word.contains('*') {
                    stage.plain_globs.push(stage.words.len());
                }
                stage.words.push(word);
            }
        }
    };
    while let Some((offset, c)) = chars.next() {
        match quote {
            Some(active) if c == active => quote = None,
            Some('"') if c == '\\' && matches!(chars.peek(), Some((_, '$' | '`' | '"' | '\\'))) => {
                word.push(chars.next().unwrap().1);
            }
            Some(_) => word.push(c),
            None if matches!(c, '\'' | '"') => {
                started = true;
                plain = false;
                quote = Some(c);
            }
            None if c == '\\' => {
                started = true;
                plain = false;
                // The workspace adapter also accepts native absolute Windows
                // spellings. Relative operands use Bash escaping on every OS.
                let native = cfg!(windows)
                    && (word.as_bytes().get(1) == Some(&b':')
                        || word.starts_with("\\\\")
                        || word.is_empty() && matches!(chars.peek(), Some((_, '\\'))))
                    && chars.peek().is_some_and(|(_, c)| !is_shell_blank(*c));
                let character = if native {
                    c
                } else {
                    chars.next().map_or(c, |(_, next)| next)
                };
                word.push(character);
            }
            None if c == '#' && !started => {
                stage_end = offset;
                break;
            }
            None => {
                let combined = c == '&' && matches!(chars.peek(), Some((_, '>')));
                let redirection = combined || matches!(c, '<' | '>');
                let separator = matches!(c, ';' | '&' | '|') && !combined;
                if !(is_shell_blank(c) || redirection || separator) {
                    started = true;
                    word.push(c);
                    continue;
                }
                if started {
                    // An unquoted number attached to the operator is an FD.
                    if redirection
                        && !combined
                        && redirect.is_none()
                        && plain
                        && word.bytes().all(|b| b.is_ascii_digit())
                    {
                        word.clear();
                    } else {
                        finish_word(&mut stage, &mut heredocs, &mut redirect, &mut word, plain);
                    }
                    started = false;
                    plain = true;
                }
                if redirection || separator {
                    if matches!(redirect.take(), Some(Redirect::Output)) {
                        stage.outputs.push(String::new());
                    }
                }
                if redirection {
                    if combined {
                        chars.next();
                    }
                    let output = c != '<';
                    let repeated = take(&mut chars, if output { '>' } else { '<' });
                    redirect = Some(if !combined && !repeated && take(&mut chars, '&') {
                        Redirect::Input // Descriptor duplication.
                    } else if output {
                        if !repeated {
                            take(&mut chars, '|');
                        }
                        Redirect::Output
                    } else if repeated && !take(&mut chars, '<') {
                        take(&mut chars, '-');
                        Redirect::Heredoc
                    } else if !repeated && take(&mut chars, '>') {
                        Redirect::Output // Read/write open can create the file.
                    } else {
                        Redirect::Input
                    });
                } else if separator {
                    let or = c == '|' && take(&mut chars, '|');
                    if !stage.words.is_empty() || !stage.outputs.is_empty() {
                        stage.text = &line[stage_start..offset];
                        stage.ends_with_or = or;
                        stages.push(std::mem::take(&mut stage));
                    }
                    stage_start = offset + if or { 2 } else { c.len_utf8() };
                }
            }
        }
    }
    if started {
        finish_word(&mut stage, &mut heredocs, &mut redirect, &mut word, plain);
    } else if matches!(redirect, Some(Redirect::Output)) {
        stage.outputs.push(String::new());
    }
    if !stage.words.is_empty() || !stage.outputs.is_empty() {
        stage.text = &line[stage_start..stage_end];
        stages.push(stage);
    }
    (stages, heredocs)
}

const LAUNCHERS: &[&str] = &[
    "sudo", "env", "command", "time", "nice", "npx", "bunx", "pnpm", "yarn", "exec", "dlx",
];
const FORMATTERS: &[&str] = &[
    "prettier",
    "eslint",
    "stylelint",
    "biome",
    "gofmt",
    "rustfmt",
    "black",
    "ruff",
    "isort",
];

fn is_flag(token: &str) -> bool {
    token.starts_with('-') && token.len() > 1
}

pub(super) fn operands(args: &[String]) -> impl Iterator<Item = &str> {
    indexed_operands(args).map(|(_, arg)| arg)
}

pub(super) fn indexed_operands(args: &[String]) -> impl Iterator<Item = (usize, &str)> {
    let mut options = true;
    args.iter().map(String::as_str).enumerate().filter(move |(_, arg)| {
        if options && *arg == "--" {
            options = false;
            return false;
        }
        !options || !is_flag(arg)
    })
}

fn in_place_flag(args: &[String]) -> bool {
    args.iter().any(|argument| {
        argument == "--in-place"
            || argument.starts_with("--in-place=")
            || (argument.starts_with('-')
                && !argument.starts_with("--")
                && argument[1..].contains('i'))
    })
}

/// Paths named as operands of one command. The scanner handles redirects
/// separately so their operands do not replace the destination of `cp`/`mv`.
pub(super) fn stage_targets(stage: &[String]) -> Vec<&str> {
    let mut start = 0;
    while start < stage.len() {
        let word = stage[start].trim_start_matches('(');
        let assignment = word.contains('=') && !word.starts_with('=') && !word.contains('/');
        if LAUNCHERS.contains(&word) || assignment || is_flag(word) && start > 0 {
            start += 1;
        } else {
            break;
        }
    }
    let Some(first) = stage.get(start) else {
        return Vec::new();
    };
    let cmd = first.trim_start_matches('(');
    let args = &stage[start + 1..];
    match cmd {
        "sed" | "gsed" | "perl" if in_place_flag(args) => operands(args).collect(),
        "tee" | "touch" => operands(args).collect(),
        "cp" | "install" | "rsync" => {
            let mut positional = operands(args);
            positional.next();
            positional.last().into_iter().collect()
        }
        "dd" => args
            .iter()
            .filter_map(|argument| argument.strip_prefix("of="))
            .collect(),
        _ => {
            let formatter = FORMATTERS.contains(&cmd)
                || args
                    .iter()
                    .any(|argument| FORMATTERS.contains(&argument.as_str()));
            let writes = args.iter().any(|argument| {
                matches!(argument.as_str(), "--write" | "--fix" | "-w" | "--in-place")
            });
            if formatter && writes {
                operands(args)
                    .filter(|argument| !FORMATTERS.contains(argument))
                    .collect()
            } else {
                Vec::new()
            }
        }
    }
}

const INTERPRETER_WRITE_MARKERS: &[&str] = &[
    "write_text(",
    "write_bytes(",
    "writeFileSync(",
    "writeFile(",
    "appendFileSync(",
    "appendFile(",
    "copyFileSync(",
    "renameSync(",
    "shutil.copy",
    "shutil.move",
    "os.replace(",
    "os.rename(",
    ".write(",
];

fn path_like_literal(text: &str) -> bool {
    if text.len() < 2
        || text.len() > 260
        || text.starts_with('-')
        || text.contains("://")
        || text.chars().any(|character| {
            character.is_whitespace()
                || character.is_control()
                || matches!(
                    character,
                    '$' | '{' | '}' | '*' | '?' | '<' | '>' | '|' | '(' | ')'
                )
        })
    {
        return false;
    }
    if text.contains('/') {
        return true;
    }
    match text.rsplit_once('.') {
        Some((stem, extension)) => {
            !stem.is_empty()
                && (1..=8).contains(&extension.len())
                && extension
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric())
        }
        None => false,
    }
}

fn collect_quoted_literals(text: &str, quote_filter: Option<char>, leads: &mut Vec<String>) {
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        let is_quote = match quote_filter {
            Some(expected) => character == expected,
            None => character == '\'' || character == '"',
        };
        if !is_quote {
            continue;
        }
        let mut literal = String::new();
        let mut closed = false;
        for next in characters.by_ref() {
            if next == character {
                closed = true;
                break;
            }
            if next == '\n' || next == '\\' || literal.len() > 300 {
                break;
            }
            literal.push(next);
        }
        if !closed {
            continue;
        }
        if path_like_literal(&literal) {
            if !leads.contains(&literal) {
                leads.push(literal);
            }
        } else if quote_filter.is_none() {
            // Inline scripts like `python3 -c "open('a.ts','w').write('x')"`
            // wrap the code body in outer quotes; inspect opposite-quoted
            // literals inside non-path code bodies.
            let inner_quote = if character == '"' { '\'' } else { '"' };
            collect_quoted_literals(&literal, Some(inner_quote), leads);
        }
    }
}

/// Quoted path-like string literals of a command that also contains an
/// interpreter file-write call (`open(p, 'w').write(...)`, `writeFileSync`).
/// This is deliberately broad; the baseline comparison removes every literal
/// that was only read or never changed.
pub(super) fn interpreter_leads(command: &str) -> Vec<String> {
    if !INTERPRETER_WRITE_MARKERS
        .iter()
        .any(|marker| command.contains(marker))
    {
        return Vec::new();
    }
    let mut leads = Vec::new();
    collect_quoted_literals(command, None, &mut leads);
    leads
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn here_document_delimiters_ignore_here_strings() {
        assert_eq!(scan_line("cat > a.mjs <<'EOF'").1, ["EOF"]);
        assert_eq!(scan_line("python3 - <<-\"PY\"").1, ["PY"]);
        assert_eq!(scan_line("cat <<'ONE' <<-T\"WO\"").1, ["ONE", "TWO"]);
        assert!(scan_line("grep x <<< \"text\"").1.is_empty());
        assert!(scan_line("echo done").1.is_empty());
    }

    #[test]
    fn names_the_files_a_write_capable_command_mentions() {
        let leads = |command: &str| {
            scan_line(command)
                .0
                .into_iter()
                .flat_map(|stage| {
                    let operands: Vec<_> = stage_targets(&stage.words)
                        .into_iter().map(str::to_owned).collect();
                    stage.outputs.into_iter().chain(operands)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(leads("sed -i 's/a/b/' README.md"), ["s/a/b/", "README.md"]);
        assert_eq!(leads("sed -n '1p' README.md"), Vec::<String>::new());
        assert_eq!(leads("cat > scripts/a.mjs <<'EOF'"), ["scripts/a.mjs"]);
        assert_eq!(leads("echo hi >> notes.txt"), ["notes.txt"]);
        assert_eq!(leads("make 2>&1 | tee build.log"), ["build.log"]);
        assert_eq!(leads("cp -r template out/app"), ["out/app"]);
        assert_eq!(leads("npx prettier --write src/a.ts"), ["src/a.ts"]);
        assert_eq!(leads("grep -rn foo src"), Vec::<String>::new());
        assert_eq!(leads("echo a > /dev/null"), ["/dev/null"]);
    }

    #[test]
    fn interpreter_scripts_name_quoted_paths_only_when_they_write() {
        let script =
            "python3 - <<'EOF'\np='src/styles.css'\ns=open(p).read()\nopen(p,'w').write(s)\nEOF";
        assert_eq!(interpreter_leads(script), ["src/styles.css"]);
        assert!(interpreter_leads("python3 -c \"print(open('src/a.css').read())\"").is_empty());
    }
}
