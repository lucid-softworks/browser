//! GLSL ES 1.00 preprocessing. Source tokens retain their physical line
//! until substitution. Replacement tokens inherit the invocation location.
use super::{condition, HashMap, Result};
use std::{collections::VecDeque, rc::Rc};

type Word = Rc<str>;
#[derive(Clone)]
struct Token {
    text: Word,
    line: i32,
    // Macros already being replaced cannot recursively expand themselves.
    disabled: Rc<Vec<Word>>,
}

#[derive(PartialEq)]
struct Macro {
    params: Option<Vec<Word>>,
    body: Vec<Word>,
    // Redefinitions must keep whitespace in the same positions. The
    // amount of whitespace and the spacing of formal parameters can vary.
    spelling: String,
}

#[derive(Default)]
struct Processor {
    macros: HashMap<Word, Macro>,
    file: i32,
    work: usize,
}

fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && s.len() <= 256
}

fn builtin(s: &str) -> bool {
    matches!(
        s,
        "GL_ES" | "GL_FRAGMENT_PRECISION_HIGH" | "__VERSION__" | "__LINE__" | "__FILE__"
    )
}

fn macro_name(s: &str) -> Result<()> {
    if !identifier(s) || builtin(s) || s.starts_with("GL_") || s == "defined" {
        return Err("Invalid macro name");
    }
    Ok(())
}

// Keep a preprocessing number together, including a sign on its exponent.
// This also prevents substitution inside identifiers and hexadecimal literals.
fn word(src: &str) -> &str {
    let b = src.as_bytes();
    let number = b[0].is_ascii_digit() || b[0] == b'.' && b.get(1).is_some_and(u8::is_ascii_digit);
    let n = if number || b[0].is_ascii_alphabetic() || b[0] == b'_' {
        let mut n = 1;
        while n < b.len()
            && (b[n].is_ascii_alphanumeric()
                || b[n] == b'_'
                || number
                    && (b[n] == b'.'
                        || matches!(b[n], b'+' | b'-')
                            && matches!(b[n - 1], b'e' | b'E')
                            && !src.starts_with("0x")
                            && !src.starts_with("0X")))
        {
            n += 1;
        }
        n
    } else if matches!(
        src.get(..2),
        Some(
            "||" | "&&"
                | "^^"
                | "=="
                | "!="
                | "<="
                | ">="
                | "<<"
                | ">>"
                | "++"
                | "--"
                | "+="
                | "-="
                | "*="
                | "/="
                | "%="
                | "&="
                | "|="
                | "^="
        )
    ) {
        2
    } else {
        1
    };
    &src[..n]
}

fn words(mut src: &str) -> Result<Vec<Word>> {
    let mut out = vec![];
    while !src.trim_start().is_empty() {
        src = src.trim_start();
        let name = word(src);
        if name.len() > 256 || out.len() >= 131072 {
            return Err("Preprocessing token limit");
        }
        out.push(Word::from(name));
        src = &src[name.len()..];
    }
    Ok(out)
}

impl Processor {
    fn defined(&self, name: &str) -> bool {
        builtin(name) || self.macros.contains_key(name)
    }

    fn define(&mut self, tail: &str) -> Result<()> {
        if tail.is_empty() {
            return Err("Missing macro name");
        }
        let name = word(tail);
        macro_name(name)?;
        let mut value = &tail[name.len()..];
        let mut params = None;
        if let Some(list) = value.strip_prefix('(') {
            let (list, body) = list.split_once(')').ok_or("Missing closing parenthesis")?;
            let mut names = vec![];
            if !list.trim().is_empty() {
                for param in list.split(',').map(str::trim) {
                    let param = Word::from(param);
                    if !identifier(&param) || names.contains(&param) || names.len() >= 128 {
                        return Err("Invalid macro parameter");
                    }
                    names.push(param);
                }
            }
            params = Some(names);
            value = body;
        }
        let next = Macro {
            params,
            body: words(value)?,
            spelling: value.split_whitespace().collect::<Vec<_>>().join(" "),
        };
        if self.macros.get(name).is_some_and(|old| *old != next) {
            return Err("Conflicting macro definition");
        }
        self.macros.insert(Word::from(name), next);
        Ok(())
    }

    fn charge(&mut self, n: usize) -> Result<()> {
        self.work = self.work.saturating_add(n);
        if self.work > 1 << 19 {
            return Err("Macro expansion limit exceeded");
        }
        Ok(())
    }

    fn arguments(
        &mut self,
        input: &mut VecDeque<Token>,
        arity: usize,
        depth: usize,
    ) -> Result<(Vec<Vec<Token>>, i32)> {
        let mut nested = 0;
        let mut args = vec![];
        let mut current = VecDeque::new();
        while let Some(t) = input.pop_front() {
            self.charge(1)?;
            match t.text.as_ref() {
                ")" | "," if nested == 0 => {
                    if t.text.as_ref() == ")" && arity == 0 && args.is_empty() && current.is_empty()
                    {
                        return Ok((args, t.line));
                    }
                    if args.len() >= arity {
                        return Err("Too many macro arguments");
                    }
                    args.push(self.expand(std::mem::take(&mut current), depth + 1, false)?);
                    if t.text.as_ref() == ")" {
                        if args.len() != arity {
                            return Err("Missing macro argument");
                        }
                        return Ok((args, t.line));
                    }
                    continue;
                }
                "(" => nested += 1,
                ")" => nested -= 1,
                _ => (),
            }
            current.push_back(t);
        }
        Err("Unterminated macro invocation")
    }

    fn expand(
        &mut self,
        mut input: VecDeque<Token>,
        depth: usize,
        conditional: bool,
    ) -> Result<Vec<Token>> {
        if depth > 32 {
            return Err("Nested macro call limit");
        }
        let mut output = vec![];
        while let Some(mut t) = input.pop_front() {
            self.charge(1)?;
            let name = t.text.as_ref();
            let value = match name {
                "defined" if conditional => {
                    if !t.disabled.is_empty() {
                        return Err("Macro expanded to defined");
                    }
                    let mut id = input.pop_front().ok_or("Missing macro name")?;
                    if id.text.as_ref() == "(" {
                        id = input.pop_front().ok_or("Missing macro name")?;
                        if input.pop_front().as_ref().map(|t| t.text.as_ref()) != Some(")") {
                            return Err("Expected closing parenthesis after defined");
                        }
                    }
                    if !identifier(&id.text) {
                        return Err("Invalid defined operand");
                    }
                    Some(i32::from(self.defined(&id.text)))
                }
                "GL_ES" | "GL_FRAGMENT_PRECISION_HIGH" => Some(1),
                "__VERSION__" => Some(100),
                "__LINE__" => Some(t.line),
                "__FILE__" => Some(self.file),
                _ => None,
            };
            if let Some(v) = value {
                t.text = Word::from(v.to_string());
                output.push(t);
                continue;
            }
            let Some(def) = self.macros.get(name) else {
                output.push(t);
                continue;
            };
            if t.disabled.contains(&t.text)
                || def.params.is_some() && !input.front().is_some_and(|v| v.text.as_ref() == "(")
            {
                output.push(t);
                continue;
            }
            if t.disabled.len() >= 32 {
                return Err("Macro expansion depth exceeded");
            }
            let (args, line) = if let Some(params) = &def.params {
                input.pop_front();
                self.arguments(&mut input, params.len(), depth)?
            } else {
                (vec![], t.line)
            };
            let mut disabled = (*t.disabled).clone();
            disabled.push(t.text.clone());
            let disabled = Rc::new(disabled);
            let def = &self.macros[name];
            // Rescan the replacement with the remaining input, since an
            // object macro can supply the function name or opening tokens.
            for w in def.body.iter().rev() {
                if let Some(i) = def
                    .params
                    .as_ref()
                    .and_then(|params| params.iter().position(|p| p == w))
                {
                    self.work += args[i].len();
                    if self.work > 1 << 19 {
                        return Err("Macro expansion limit exceeded");
                    }
                    for v in args[i].iter().rev() {
                        input.push_front(Token {
                            text: v.text.clone(),
                            line: v.line,
                            disabled: disabled.clone(),
                        });
                    }
                } else {
                    self.work += 1;
                    if self.work > 1 << 19 {
                        return Err("Macro expansion limit exceeded");
                    }
                    input.push_front(Token {
                        text: w.clone(),
                        line,
                        disabled: disabled.clone(),
                    });
                }
            }
        }
        Ok(output)
    }

    fn expression(
        &mut self,
        src: &str,
        line: i32,
        conditional: bool,
    ) -> Result<(i32, Option<i32>)> {
        if !src.is_ascii() {
            return Err("Invalid directive character");
        }
        let mut tokens = VecDeque::new();
        append(&mut tokens, src, line)?;
        let expanded = self.expand(tokens, 0, conditional)?;
        let text: Vec<_> = expanded.iter().map(|t| t.text.as_ref()).collect();
        condition::evaluate(&text, !conditional)
    }

    fn flush(&mut self, tokens: &mut VecDeque<Token>, out: &mut String) -> Result<()> {
        for t in self.expand(std::mem::take(tokens), 0, false)? {
            out.push_str(&t.text);
            out.push(' ');
            if out.len() > 1 << 20 {
                return Err("Shader expansion limit exceeded");
            }
        }
        Ok(())
    }
}

fn append(tokens: &mut VecDeque<Token>, src: &str, line: i32) -> Result<()> {
    let disabled = Rc::default();
    for text in words(src)? {
        if tokens.len() >= 131072 {
            return Err("Shader token limit");
        }
        tokens.push_back(Token {
            text,
            line,
            disabled: Rc::clone(&disabled),
        });
    }
    Ok(())
}

fn extension(tail: &str) -> Result<()> {
    let (name, mode) = tail.split_once(':').ok_or("Missing extension behavior")?;
    let name = name.trim();
    if !identifier(name) {
        return Err("Invalid extension name");
    }
    match mode.trim() {
        "warn" | "disable" => Ok(()),
        "enable" if name != "all" => Ok(()),
        "require" => Err("Unsupported required shader extension"),
        _ => Err("Invalid extension behavior"),
    }
}

#[cfg(test)]
pub(super) fn run(src: &str) -> Result<String> {
    process(src, &mut false)
}
pub(super) fn process(src: &str, invariant_all: &mut bool) -> Result<String> {
    // Most shaders have no directives or predefined identifiers.
    if !src.contains('#') && !src.contains("__") && !src.contains("GL_") {
        if !super::super::bindings::valid_string(src) {
            return Err("Invalid character in shader");
        }
        return Ok(src.to_owned());
    }
    let mut processor = Processor::default();
    let mut tokens = VecDeque::new();
    let mut out = String::new();
    let mut stack = vec![];
    let mut active = true;
    let mut first = true;
    let mut line_number = 0i32;
    for raw in src.split('\n') {
        // A block comment is one space, even across physical lines. Its
        // newlines still advance __LINE__ without ending a directive.
        line_number = line_number
            .checked_add(1 + raw.matches('\r').count() as i32)
            .ok_or("Line number overflow")?;
        let line = raw.trim_matches(|c: char| c.is_ascii_whitespace());
        if line.is_empty() {
            continue;
        }
        if active && !super::super::bindings::valid_string(line) {
            return Err("Invalid character in shader");
        }
        let at_start = std::mem::replace(&mut first, false);
        let Some(directive) = line.strip_prefix('#') else {
            if active {
                append(&mut tokens, line, line_number)?;
            }
            continue;
        };
        processor.flush(&mut tokens, &mut out)?;
        let directive = directive.trim_start();
        let n = directive
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        let (op, tail) = directive.split_at(n);
        let tail = tail.trim();
        match op {
            "ifdef" | "ifndef" | "if" => {
                let cond = match op {
                    _ if !active => false,
                    "if" => processor.expression(tail, line_number, true)?.0 != 0,
                    _ if !identifier(tail) => return Err("Expected one macro name"),
                    _ => processor.defined(tail) == (op == "ifdef"),
                };
                stack.push((active, cond, false));
                active &= cond;
            }
            "else" | "elif" => {
                let (parent, taken, saw_else) =
                    stack.last_mut().ok_or("Unmatched conditional branch")?;
                if *saw_else || op == "else" && !tail.is_empty() {
                    return Err("Invalid #else");
                }
                *saw_else = op == "else";
                active = *parent
                    && !*taken
                    && (*saw_else || processor.expression(tail, line_number, true)?.0 != 0);
                *taken |= active;
            }
            "endif" if tail.is_empty() => active = stack.pop().ok_or("Unexpected #endif")?.0,
            "endif" => return Err("Unexpected tokens after #endif"),
            _ if !active => (),
            "define" => processor.define(tail)?,
            "undef" => {
                macro_name(tail)?;
                processor.macros.remove(tail);
            }
            "version" if at_start && tail == "100" => (),
            "extension" => extension(tail)?,
            "line" => {
                let (number, file) = processor.expression(tail, line_number, false)?;
                if number < 0 || file.is_some_and(|f| f < 0) {
                    return Err("Invalid source location");
                }
                line_number = number - 1;
                if let Some(file) = file {
                    processor.file = file;
                }
            }
            "pragma" if tail.split_whitespace().collect::<String>() == "STDGLinvariant(all)" => {
                if !out.is_empty() {
                    return Err("Invariant pragma must precede declarations");
                }
                *invariant_all = true;
            }
            "pragma" => (),
            "" if tail.is_empty() => (),
            _ => return Err("Unsupported preprocessor directive"),
        }
    }
    if !stack.is_empty() {
        return Err("Unterminated shader conditional");
    }
    processor.flush(&mut tokens, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::super::compile;
    use super::*;

    #[test]
    fn webgl_macros_expand_arguments_then_rescan_replacement_tokens() {
        let src = r#"
#define VALUE 1.0
#define SUB(VALUE,b) (VALUE-b)
#define APPLY(a, b) a * SUB(a, b)
#define F SUB
#define DROP(x)
F(APPLY(3.0, 1.0), vec2(1.0, 2.0).x) DROP(2.0)
"#;
        assert_eq!(
            run(src).unwrap().trim(),
            "( 3.0 * ( 3.0 - 1.0 ) - vec2 ( 1.0 , 2.0 ) . x )"
        );
        assert!(compile(
            "#define EMPTY(x)\n#define M EMPTY((M)\nM)\nvoid main(){}",
            true
        )
        .is_ok());
        assert!(compile(
            "#define F(a,b) a+b\n#define F( a, b ) a+b\nvoid main(){gl_Position=vec4(F(1.,2.));}",
            true
        )
        .is_ok());
        assert!(compile(
            "#define F(a,b) a+b\n#define F(a,c) a+c\nvoid main(){}",
            true
        )
        .is_err());
    }

    #[test]
    fn webgl_line_directives_and_multiline_invocations_preserve_locations() {
        let src="#define FILE 4\n#define AT(x,y) __LINE__,__FILE__,x,y\n#line (20+3) FILE\nAT(__LINE__,\n__LINE__\n)";
        assert_eq!(run(src).unwrap().trim(), "25 , 4 , 23 , 24");
        let src =
            &super::super::strip_comments("#define C /* block\n*/ vec4(1.)\nC __LINE__").unwrap();
        assert_eq!(run(src).unwrap().trim(), "vec4 ( 1. ) 3");
        assert!(compile(
            "#define C /* block\n*/ vec4(1.)\nvoid main(){gl_Position=C;}",
            true
        )
        .is_ok());
    }

    #[test]
    fn webgl_preprocessor_rejects_malformed_directives_and_limits_expansion() {
        for directive in [
            "#define A (1 - 2)\n#define A (1- 2)",
            "#define 123 a",
            "#define F(x,x) x",
            "#undef a.b",
            "#ifdef 2\n#endif",
            "#extension bad : WARN",
            "#extension all : require",
            "#extension name",
            "#line",
            "#line 1 2 3",
            "#version 100 extra",
            "#define V 1\n#version 100",
            "#define A defined(B)\n#if A\n#endif",
            "#define F(x) x\nF(1.,2.)",
        ] {
            assert!(run(directive).is_err(), "{directive}");
        }
        let mut chain = String::from("#define M0 0\n");
        for i in 0..35 {
            chain.push_str(&format!("#define M{} M{i} M{i}\n", i + 1));
        }
        chain.push_str("M35");
        assert!(run(&chain).is_err());
        assert_eq!(run("#define A B\n#define B A\nA").unwrap().trim(), "A");
    }
}
