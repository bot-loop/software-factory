//! 파서가 만든 구문 트리를 깊이 먼저로 훑어 명령 호출과 함수 정의를 순서대로 모은다.
//! brush-parser는 낱말 안의 `$(...)`, 백틱, 산술식을 글로 남겨 두므로 여기서 다시 읽는다.

use crate::wrapper::Arg;
use brush_parser::ast::{
    AndOr, AndOrList, AssignmentValue, Command, CommandPrefixOrSuffixItem, CompoundCommand,
    CompoundList, ExtendedTestExpr, IoFileRedirectTarget, IoRedirect, Pipeline, Program,
    SimpleCommand, SubshellCommand, Word,
};
use brush_parser::word::{self, ParameterExpr, WordPiece, WordPieceWithSource};
use brush_parser::{arithmetic, Parser, ParserOptions};

/// 훑으며 만난 것이다.
pub(crate) enum Event {
    /// 명령 하나의 낱말들. 글자 그대로가 아닌 낱말은 `None`이다.
    Call(Vec<Arg>),
    /// 글 안에서 정의한 함수 이름이다.
    Func(String),
}

pub(crate) struct Walker {
    opts: ParserOptions,
    /// 지금 훑는 글. 함수 정의가 `function` 낱말로 시작했는지 보는 데 쓴다.
    src: String,
    pub(crate) events: Vec<Event>,
}

/// 낱말이 따옴표, 변수, 치환 없이 글자 그대로인지 본다. 백슬래시는 그대로 남긴다.
fn literal(w: &Word) -> Arg {
    let raw = &w.value;
    (!raw.contains(['\'', '"', '$', '`'])).then(|| raw.clone())
}

impl Walker {
    pub(crate) fn new(opts: ParserOptions, src: &str) -> Self {
        Self {
            opts,
            src: src.to_string(),
            events: Vec::new(),
        }
    }

    /// POSIX로 읽는 중인가. brush-parser는 이때도 bash 문법을 받아 주므로 여기서 걸러 낸다.
    fn posix(&self) -> bool {
        self.opts.posix_mode
    }

    /// `function foo { ...; }`처럼 bash에만 있는 함수 정의 꼴인가.
    fn function_keyword(&self, name: &Word) -> bool {
        let Some(loc) = &name.loc else { return false };
        let before = self.src.get(..loc.start.byte_offset).unwrap_or("");
        before.trim_end().ends_with("function")
    }

    /// 구문 트리 전체를 훑는다. 읽지 못하는 대목이 있으면 `false`다.
    pub(crate) fn program(&mut self, p: &Program) -> bool {
        p.complete_commands.iter().all(|c| self.compound_list(c))
    }

    fn compound_list(&mut self, l: &CompoundList) -> bool {
        l.0.iter().all(|item| self.and_or(&item.0))
    }

    fn and_or(&mut self, l: &AndOrList) -> bool {
        self.pipeline(&l.first)
            && l.additional.iter().all(|a| match a {
                AndOr::And(p) | AndOr::Or(p) => self.pipeline(p),
            })
    }

    fn pipeline(&mut self, p: &Pipeline) -> bool {
        p.seq.iter().all(|c| self.command(c))
    }

    fn command(&mut self, c: &Command) -> bool {
        match c {
            Command::Simple(s) => self.simple(s),
            Command::Compound(cc, redirs) => {
                self.compound(cc)
                    && redirs
                        .as_ref()
                        .is_none_or(|r| r.0.iter().all(|x| self.redirect(x)))
            }
            Command::Function(f) => {
                if self.posix() && self.function_keyword(&f.fname) {
                    return false;
                }
                self.events.push(Event::Func(f.fname.value.clone()));
                self.compound(&f.body.0)
                    && f.body
                        .1
                        .as_ref()
                        .is_none_or(|r| r.0.iter().all(|x| self.redirect(x)))
            }
        }
    }

    fn compound(&mut self, c: &CompoundCommand) -> bool {
        // 산술식 명령, `for ((;;))`, `[[ ]]`, coproc은 bash에만 있다
        let bash_only = matches!(
            c,
            CompoundCommand::Arithmetic(_)
                | CompoundCommand::ArithmeticForClause(_)
                | CompoundCommand::ExtendedTest(_)
                | CompoundCommand::Coprocess(_)
        );
        if self.posix() && bash_only {
            return false;
        }
        match c {
            CompoundCommand::Arithmetic(a) => self.arith(&a.expr.value),
            CompoundCommand::ArithmeticForClause(f) => {
                [&f.initializer, &f.condition, &f.updater]
                    .into_iter()
                    .flatten()
                    .all(|e| self.arith(&e.value))
                    && self.compound_list(&f.body.list)
            }
            CompoundCommand::BraceGroup(b) => self.compound_list(&b.list),
            CompoundCommand::Subshell(s) => self.compound_list(&s.list),
            CompoundCommand::ForClause(f) => {
                f.values.iter().flatten().all(|w| self.word(w)) && self.compound_list(&f.body.list)
            }
            CompoundCommand::CaseClause(c) => {
                self.word(&c.value)
                    && c.cases.iter().all(|item| {
                        item.patterns.iter().all(|w| self.word(w))
                            && item.cmd.as_ref().is_none_or(|l| self.compound_list(l))
                    })
            }
            CompoundCommand::IfClause(i) => {
                self.compound_list(&i.condition)
                    && self.compound_list(&i.then)
                    && i.elses.iter().flatten().all(|e| {
                        e.condition.as_ref().is_none_or(|l| self.compound_list(l))
                            && self.compound_list(&e.body)
                    })
            }
            CompoundCommand::WhileClause(w) | CompoundCommand::UntilClause(w) => {
                self.compound_list(&w.0) && self.compound_list(&w.1.list)
            }
            CompoundCommand::Coprocess(c) => self.command(&c.body),
            CompoundCommand::ExtendedTest(t) => self.test_expr(&t.expr),
        }
    }

    fn test_expr(&mut self, e: &ExtendedTestExpr) -> bool {
        match e {
            ExtendedTestExpr::And(a, b) | ExtendedTestExpr::Or(a, b) => {
                self.test_expr(a) && self.test_expr(b)
            }
            ExtendedTestExpr::Not(a) | ExtendedTestExpr::Parenthesized(a) => self.test_expr(a),
            ExtendedTestExpr::UnaryTest(_, w) => self.word(w),
            ExtendedTestExpr::BinaryTest(_, a, b) => self.word(a) && self.word(b),
        }
    }

    fn simple(&mut self, s: &SimpleCommand) -> bool {
        // POSIX 모드의 brush-parser는 `[[`를 보통 명령 이름으로 읽는다. dash는 `[[`를 모른다.
        if self.posix() && s.word_or_name.as_ref().is_some_and(|w| w.value == "[[") {
            return false;
        }
        let items = s
            .prefix
            .iter()
            .flat_map(|p| &p.0)
            .chain(s.suffix.iter().flat_map(|p| &p.0));
        let mut args: Vec<Arg> = Vec::new();
        let mut redirects = Vec::new();
        let mut inner: Vec<&Word> = Vec::new();
        let mut subshells: Vec<&SubshellCommand> = Vec::new();
        let prefix_len = s.prefix.as_ref().map_or(0, |p| p.0.len());
        for (i, item) in items.enumerate() {
            let in_prefix = i < prefix_len;
            match item {
                CommandPrefixOrSuffixItem::IoRedirect(r) => redirects.push(r),
                CommandPrefixOrSuffixItem::Word(w) => {
                    args.push(literal(w));
                    inner.push(w);
                }
                CommandPrefixOrSuffixItem::AssignmentWord(a, w) => {
                    // 명령 앞의 지정은 이름이 아니다. 뒤에 오면 `env FOO=1`처럼 낱말이다.
                    if !in_prefix {
                        args.push(literal(w));
                    }
                    match &a.value {
                        AssignmentValue::Scalar(v) => inner.push(v),
                        AssignmentValue::Array(items) => {
                            if self.posix() {
                                return false;
                            }
                            for (k, v) in items {
                                inner.extend(k.iter());
                                inner.push(v);
                            }
                        }
                    }
                }
                CommandPrefixOrSuffixItem::ProcessSubstitution(_, sub) => {
                    if self.posix() {
                        return false;
                    }
                    subshells.push(sub);
                }
            }
        }
        if let Some(w) = &s.word_or_name {
            // 명령 이름은 낱말들 맨 앞에 온다.
            args.insert(0, literal(w));
            inner.insert(0, w);
        }
        self.events.push(Event::Call(args));
        inner.into_iter().all(|w| self.word(w))
            && subshells
                .into_iter()
                .all(|sub| self.compound_list(&sub.list))
            && redirects.into_iter().all(|r| self.redirect(r))
    }

    fn redirect(&mut self, r: &IoRedirect) -> bool {
        match r {
            IoRedirect::File(_, _, target) => match target {
                IoFileRedirectTarget::Filename(w) | IoFileRedirectTarget::Duplicate(w) => {
                    self.word(w)
                }
                IoFileRedirectTarget::ProcessSubstitution(_, sub) => self.compound_list(&sub.list),
                IoFileRedirectTarget::Fd(_) => true,
            },
            IoRedirect::HereDocument(_, h) => {
                // 끝말을 따옴표로 감싸지 않은 본문만 셸이 풀어 읽는다.
                if !h.requires_expansion {
                    return true;
                }
                match word::parse_heredoc(&h.doc.value, &self.opts) {
                    Ok(pieces) => self.pieces(&pieces),
                    Err(_) => false,
                }
            }
            // `<<<`와 `&>`는 bash에만 있다
            IoRedirect::HereString(_, w) | IoRedirect::OutputAndError(w, _) => {
                !self.posix() && self.word(w)
            }
        }
    }

    /// 낱말 안의 명령 치환을 읽는다.
    fn word(&mut self, w: &Word) -> bool {
        if !w.value.contains(['$', '`', '<', '>']) {
            return true;
        }
        match word::parse(&w.value, &self.opts) {
            Ok(pieces) => self.pieces(&pieces),
            Err(_) => false,
        }
    }

    fn pieces(&mut self, pieces: &[WordPieceWithSource]) -> bool {
        // POSIX로 읽을 때 brush-parser는 `${x//a/b}`, `${x:0:3}`처럼 POSIX에 없는 확장을 `$`와 `{...}` 두 글로 갈라 남긴다
        let split_expansion = pieces.windows(2).any(|w| {
            matches!((&w[0].piece, &w[1].piece), (WordPiece::Text(a), WordPiece::Text(b)) if a.ends_with('$') && b.starts_with('{'))
        });
        if self.posix() && split_expansion {
            return false;
        }
        pieces.iter().all(|p| match &p.piece {
            WordPiece::CommandSubstitution(s) | WordPiece::BackquotedCommandSubstitution(s) => {
                self.script(s)
            }
            WordPiece::DoubleQuotedSequence(inner)
            | WordPiece::GettextDoubleQuotedSequence(inner) => self.pieces(inner),
            WordPiece::ArithmeticExpression(e) => self.arith(&e.value),
            WordPiece::ParameterExpansion(e) => self.param(e),
            _ => true,
        })
    }

    /// 명령 치환 안의 글을 같은 문법으로 읽는다.
    fn script(&mut self, s: &str) -> bool {
        let Ok(p) = Parser::new(s.as_bytes(), &self.opts).parse_program() else {
            return false;
        };
        let outer = std::mem::replace(&mut self.src, s.to_string());
        let ok = self.program(&p);
        self.src = outer;
        ok
    }

    /// 산술식은 식으로 읽히는지 보고, 안의 명령 치환은 따로 읽는다. `$((cd /; pwd))`처럼 식이 아니면 읽지 못한 글이다.
    fn arith(&mut self, e: &str) -> bool {
        let mut rest = e;
        let mut flat = String::new();
        while let Some(at) = rest.find("$(") {
            let body = &rest[at + 2..];
            let Some(end) = matching_paren(body) else {
                return false;
            };
            if !self.script(&body[..end]) {
                return false;
            }
            flat.push_str(&rest[..at]);
            flat.push('0');
            rest = &body[end + 1..];
        }
        flat.push_str(rest);
        arithmetic::parse(&flat).is_ok()
    }

    /// `${x:-$(cmd)}`처럼 매개변수 확장 안에 든 글을 읽는다. POSIX에 없는 꼴은 POSIX로 읽지 않는다.
    fn param(&mut self, e: &ParameterExpr) -> bool {
        use ParameterExpr as P;
        let (indirect, texts): (bool, Vec<&str>) = match e {
            P::Parameter { indirect, .. } | P::ParameterLength { indirect, .. } => {
                (*indirect, vec![])
            }
            P::UseDefaultValues {
                indirect,
                default_value: t,
                ..
            }
            | P::AssignDefaultValues {
                indirect,
                default_value: t,
                ..
            } => (*indirect, t.as_deref().into_iter().collect()),
            P::IndicateErrorIfNullOrUnset {
                indirect,
                error_message: t,
                ..
            } => (*indirect, t.as_deref().into_iter().collect()),
            P::UseAlternativeValue {
                indirect,
                alternative_value: t,
                ..
            } => (*indirect, t.as_deref().into_iter().collect()),
            P::RemoveSmallestSuffixPattern {
                indirect,
                pattern: t,
                ..
            }
            | P::RemoveLargestSuffixPattern {
                indirect,
                pattern: t,
                ..
            }
            | P::RemoveSmallestPrefixPattern {
                indirect,
                pattern: t,
                ..
            }
            | P::RemoveLargestPrefixPattern {
                indirect,
                pattern: t,
                ..
            } => (*indirect, t.as_deref().into_iter().collect()),
            // 나머지는 bash에만 있다
            _ => (true, vec![]),
        };
        if self.posix() && indirect {
            return false;
        }
        texts.into_iter().all(|t| match word::parse(t, &self.opts) {
            Ok(pieces) => self.pieces(&pieces),
            Err(_) => true,
        })
    }
}

/// `$(` 뒤의 글에서 짝이 맞는 닫는 괄호의 자리다. 따옴표 안의 괄호는 세지 않는다.
fn matching_paren(s: &str) -> Option<usize> {
    let (mut depth, mut quote) = (1usize, None::<char>);
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        match (quote, c) {
            (_, '\\') if quote != Some('\'') => {
                chars.next();
            }
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}
