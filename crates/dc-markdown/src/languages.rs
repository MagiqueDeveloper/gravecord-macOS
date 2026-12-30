//! What the official client knows of each language of a code block: its names (`py` of module 768947, over the grammars
//! of module 652845) and which of its words, marks and numbers take which colour. The words follow the tree-sitter
//! highlight queries of those grammars.

use crate::highlight::Token;

/// The grammars of module 652845 a code block may name.
pub const GRAMMARS: &str = "ada agda asciidoc asm awk bash batch c c-sharp caddy capnp cedar cedarschema clojure cmake commonlisp \
    cpp css d dart devicetree diff dockerfile dot elisp elixir elm erlang fish fsharp gleam glsl go graphql \
    groovy haskell hcl hlsl html idris ini java javascript jinja2 jq json julia kotlin lean lua luau \
    markdown matlab meson ninja nix objc ocaml perl php postscript powershell prolog python query r rego \
    rescript ron ruby rust scala scheme scss solidity sparql sql ssh-config starlark styx svelte swift \
    textproto thrift tlaplus toml tsx typescript typst verilog vhdl vim vue wit x86asm xml yaml yuri zig zsh";

/// The other names of module 768947 (`b`), each with its grammar.
const ALIASES: &[(&str, &[&str])] = &[
    ("asciidoc", &["adoc"]),
    ("asm", &["arm", "mips", "armasm", "mipsasm", "avrasm"]),
    ("bash", &["sh", "shell", "console", "shellsession"]),
    ("batch", &["dos", "bat", "cmd"]),
    ("c-sharp", &["cs", "csharp", "c#"]),
    ("capnp", &["capnproto"]),
    ("clojure", &["clj", "edn", "clojure-repl"]),
    ("cmake", &["cmake.in"]),
    ("commonlisp", &["lisp"]),
    (
        "cpp",
        &[
            "h", "hpp", "cc", "cxx", "c++", "hxx", "h++", "hh", "arduino",
        ],
    ),
    ("css", &["less"]),
    ("devicetree", &["dts"]),
    ("diff", &["patch"]),
    ("dockerfile", &["docker"]),
    ("elixir", &["ex", "exs"]),
    ("erlang", &["erl", "erlang-repl"]),
    ("fsharp", &["fs", "f#"]),
    ("go", &["golang"]),
    ("graphql", &["gql"]),
    ("groovy", &["gradle"]),
    ("haskell", &["hs"]),
    ("hcl", &["tf", "tfvars"]),
    (
        "html",
        &[
            "hbs",
            "htm",
            "xhtml",
            "handlebars",
            "html.hbs",
            "html.handlebars",
            "htmlbars",
            "erb",
            "twig",
            "craftcms",
        ],
    ),
    ("java", &["jsp"]),
    (
        "javascript",
        &["js", "node", "mjs", "cjs", "jsx", "node-repl"],
    ),
    ("jinja2", &["jinja", "django"]),
    ("json", &["jsonc"]),
    ("julia", &["julia-repl", "jldoctest"]),
    ("kotlin", &["kt", "kts"]),
    ("markdown", &["md", "mkdown", "mkd"]),
    ("nix", &["nixos"]),
    (
        "objc",
        &["objectivec", "mm", "obj-c", "obj-c++", "objective-c++"],
    ),
    ("ocaml", &["ml", "mli", "sml"]),
    ("perl", &["pl", "pm"]),
    ("php", &["php-template"]),
    ("powershell", &["ps", "ps1", "psm1", "psd1", "pwsh"]),
    ("python", &["py", "gyp", "ipython", "python-repl", "pycon"]),
    ("rescript", &["re", "reasonml"]),
    (
        "ruby",
        &["rb", "cr", "crystal", "gemspec", "podspec", "irb", "thor"],
    ),
    ("rust", &["rs"]),
    ("scheme", &["scm", "rkt"]),
    ("sql", &["pgsql", "postgres", "postgresql", "n1ql"]),
    ("typescript", &["ts", "mts", "cts"]),
    ("verilog", &["v", "sv", "svh"]),
    (
        "xml",
        &[
            "xsl", "rss", "atom", "xsd", "plist", "svg", "mathml", "xjb", "wsf",
        ],
    ),
    ("yaml", &["yml"]),
];

/// `py`: the grammar a name stands for, `ansi` included. The name counts in any case; one the client does not know
/// is none.
pub fn grammar(name: &str) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("ansi") {
        return Some("ansi");
    }
    let mut grammars = GRAMMARS.split(' ');
    grammars
        .find(|known| known.eq_ignore_ascii_case(name))
        .or_else(|| {
            ALIASES
                .iter()
                .find(|(_, names)| names.iter().any(|known| known.eq_ignore_ascii_case(name)))
                .map(|(grammar, _)| *grammar)
        })
}

/// The grammar of exactly this name, as an injection asks for it: no alias, no other case.
pub fn exact(name: &str) -> Option<&'static str> {
    GRAMMARS.split(' ').find(|known| *known == name)
}

/// How comments, strings and numbers are told from the words between them.
pub enum Source {
    /// A syntax of syntect's default set, by name.
    Set(&'static str),
    /// Read by the few marks that open a comment or a string.
    Marks(Marks),
}

pub struct Marks {
    pub line_comments: &'static [&'static str],
    pub block_comment: Option<(&'static str, &'static str)>,
    /// What opens a string, longest first; the same marks close it. A mark of three goes on over line breaks.
    pub strings: &'static [&'static str],
    /// The character that keeps the next one from closing a string.
    pub escape: Option<char>,
}

/// Which words name a type.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Capital {
    Never,
    /// Those that start with a capital.
    Always,
    /// Those where a type stands (`foo x`, `new Foo`, `List<..>`, `Foo::x`), however they are written.
    InPlace,
}

/// The colours of a language's words. The lists are words apart by spaces; one marked `~` is a keyword only where a
/// name could not stand, before another word.
pub struct Words {
    pub keywords: &'static str,
    /// Words that count as operators.
    pub operator_words: &'static str,
    /// The values the language knows by name (`constant.builtin`).
    pub values: &'static str,
    /// The types it knows by name.
    pub types: &'static str,
    /// The words that change what another one does (`DESC`).
    pub attributes: &'static str,
    pub ignore_case: bool,
    /// Any other word.
    pub word: Token,
    /// A word before a `(`.
    pub call: Token,
    /// A word after a `.`, `->` or `::`.
    pub member: Token,
    /// A word before a `:` in braces or at the start of a line.
    pub key: Token,
    pub capital: Capital,
    /// The operators drawn as such, apart by spaces.
    pub operators: &'static str,
    /// The `@` of an annotation and the word after it.
    pub annotation: (Token, Token),
    pub number: Token,
    /// Characters words may hold besides letters, digits and `_`.
    pub letters: &'static str,
}

const WORDS: Words = Words {
    keywords: "",
    operator_words: "",
    values: "true false null nil",
    types: "",
    attributes: "",
    ignore_case: false,
    word: Token::Variable,
    call: Token::Title,
    member: Token::Property,
    key: Token::Variable,
    capital: Capital::Always,
    operators: "- -- -= + ++ += * *= / /= % %= < <= << <<= = == ! != > >= >> >>= & && &= | || |= ^ ^= ~ ->",
    annotation: (Token::Plain, Token::Variable),
    number: Token::Number,
    letters: "",
};

pub struct Language {
    pub source: Source,
    pub words: Words,
}

const JS_KEYWORDS: &str = "~as async await break case catch class const continue debugger default delete do else export extends finally for ~from function ~get if import in instanceof let new ~of return ~set static switch throw try typeof var void while with yield";
const TS_KEYWORDS: &str = "~as async await break case catch class const continue debugger default delete do else export extends finally for ~from function ~get if import in instanceof let new ~of return ~set static switch throw try typeof var void while with yield abstract ~declare enum implements interface keyof ~namespace private protected public ~type readonly override satisfies";
const JS_OPERATORS: &str = "- -- -= + ++ += * *= ** **= / /= % %= < <= << <<= = == === ! != !== => > >= >> >>= >>> >>>= ~ ^ & | ^= &= |= && || ?? &&= ||= ??=";
const C_KEYWORDS: &str = "break case const continue default do else enum extern for if inline return sizeof static struct switch typedef union volatile while";
const CPP_KEYWORDS: &str = "break case const continue default do else enum extern for if inline return sizeof static struct switch typedef union volatile while catch class co_await co_return co_yield constexpr constinit consteval delete explicit final friend mutable namespace noexcept new override private protected public template throw try typename using concept requires virtual import export ~module";
const C_OPERATORS: &str = "-- - -= -> = != * & && + ++ += < == > ||";
const C_TYPES: &str = "void char short int long float double signed unsigned bool size_t ssize_t ptrdiff_t intptr_t uintptr_t max_align_t int8_t int16_t int32_t int64_t uint8_t uint16_t uint32_t uint64_t char8_t char16_t char32_t char64_t auto FILE";

const SLASHES: Marks = Marks {
    line_comments: &["//"],
    block_comment: Some(("/*", "*/")),
    strings: &["\"\"\"", "\"", "'"],
    escape: Some('\\'),
};

/// The language of a grammar whose words are read by the tables here. The ones without words (markup, data, `diff`)
/// and those without a syntax to read them by are none.
pub fn language(grammar: &str) -> Option<Language> {
    let set = |name, words| {
        Some(Language {
            source: Source::Set(name),
            words,
        })
    };
    let marks = |marks, words| {
        Some(Language {
            source: Source::Marks(marks),
            words,
        })
    };
    match grammar {
        "javascript" => set(
            "JavaScript",
            Words {
                keywords: JS_KEYWORDS,
                values: "true false null undefined",
                key: Token::Property,
                operators: JS_OPERATORS,
                letters: "$",
                ..WORDS
            },
        ),
        "typescript" | "tsx" => set(
            "JavaScript",
            Words {
                keywords: TS_KEYWORDS,
                values: "true false null undefined",
                types: "any number object string symbol boolean unknown never",
                key: Token::Property,
                operators: JS_OPERATORS,
                letters: "$",
                ..WORDS
            },
        ),
        "rust" => set(
            "Rust",
            Words {
                keywords: "as async await break const continue crate default dyn else enum extern fn for gen if impl in let loop macro_rules macro match mod move mut pub raw ref return safe static struct super trait type union unsafe use where while yield",
                values: "true false",
                types: "u8 i8 u16 i16 u32 i32 u64 i64 u128 i128 isize usize f32 f64 bool str char",
                word: Token::Plain,
                key: Token::Property,
                operators: "* &",
                number: Token::Literal,
                ..WORDS
            },
        ),
        "python" | "starlark" => set(
            "Python",
            Words {
                keywords: "as assert async await break class continue def del elif else except ~exec finally for from global if import lambda nonlocal pass ~print raise return try while with yield ~match ~case",
                operator_words: "and in is not or",
                values: "None True False",
                operators: "- -= != * ** **= *= / // //= /= & &= % %= ^ ^= + -> += < << <<= <= <> = := == > >= >> >>= | |= ~ @=",
                annotation: (Token::Title, Token::Title),
                ..WORDS
            },
        ),
        "c" | "glsl" | "hlsl" => set(
            "C",
            Words {
                keywords: C_KEYWORDS,
                values: "NULL",
                types: C_TYPES,
                capital: Capital::InPlace,
                operators: C_OPERATORS,
                ..WORDS
            },
        ),
        "cpp" => set(
            "C++",
            Words {
                keywords: CPP_KEYWORDS,
                values: "NULL nullptr",
                types: C_TYPES,
                capital: Capital::InPlace,
                operators: C_OPERATORS,
                ..WORDS
            },
        ),
        "objc" => set(
            "Objective-C",
            Words {
                keywords: C_KEYWORDS,
                values: "NULL nil YES NO",
                types: C_TYPES,
                operators: C_OPERATORS,
                annotation: (Token::Keyword, Token::Keyword),
                ..WORDS
            },
        ),
        "c-sharp" => set(
            "C#",
            Words {
                keywords: "abstract add alias as async await base break case catch checked class const continue default delegate do else enum event explicit extern file finally fixed for foreach ~from ~get global goto if implicit in init interface internal is ~let lock namespace new notnull operator out override params partial private protected public readonly ~record ref remove required return sealed ~select ~set sizeof stackalloc static struct switch this throw try typeof unchecked unsafe using var virtual volatile ~when ~where while ~with yield",
                values: "true false null",
                types: "bool byte char decimal double dynamic float int long nint nuint object sbyte short string uint ulong ushort void",
                capital: Capital::InPlace,
                member: Token::Variable,
                operators: "-- - -= & &= && + ++ += < <= << <<= = == ! != => > >= >> >>= >>> >>>= | |= || ? ?? ??= ^ ^= ~ * *= / /= % %= :",
                ..WORDS
            },
        ),
        "java" => set(
            "Java",
            Words {
                keywords: "abstract assert break case catch class continue default do else enum ~exports extends final finally for if implements import instanceof interface ~module native new non-sealed ~open ~opens package ~permits private protected ~provides public ~requires ~record return ~sealed static strictfp switch synchronized throw throws ~to transient ~transitive try ~uses volatile ~when while ~with ~yield",
                values: "true false null",
                types: "boolean byte short int long char float double void super",
                member: Token::Variable,
                operators: "",
                annotation: (Token::Operator, Token::Attribute),
                ..WORDS
            },
        ),
        "go" => set(
            "Go",
            Words {
                keywords: "break case chan const continue default defer else fallthrough for func go goto if import interface map package range return select struct switch type var",
                values: "true false nil iota",
                types: "any bool byte comparable complex64 complex128 error float32 float64 int int8 int16 int32 int64 rune string uint uint8 uint16 uint32 uint64 uintptr",
                call: Token::Variable,
                operators: "-- - -= := ! != ... * *= / /= & && &= % %= ^ ^= + ++ += <- < << <<= <= = == > >= >> >>= | |= || ~",
                ..WORDS
            },
        ),
        "lua" | "luau" => set(
            "Lua",
            Words {
                keywords: "and break do else elseif end for function goto if in local not or repeat return then until while",
                values: "nil true false",
                member: Token::Variable,
                capital: Capital::Never,
                operators: "+ - * / % ^ # == ~= <= >= < > = .. // & | ~ << >>",
                ..WORDS
            },
        ),
        "php" => set(
            "PHP",
            Words {
                keywords: "abstract and as break case catch class clone const continue declare default do echo else elseif enddeclare endfor endforeach endif endswitch endwhile enum exit extends final finally fn for foreach function global goto if implements include include_once instanceof insteadof interface match namespace new or print private protected public readonly require require_once return static switch throw trait try use while xor yield",
                values: "true false null TRUE FALSE NULL",
                types: "array bool callable float int iterable mixed never object string void self",
                word: Token::Plain,
                operators: "$",
                ..WORDS
            },
        ),
        "ruby" => set(
            "Ruby",
            Words {
                keywords: "alias and begin break case class def do else elsif end ensure for if in module next or private protected public rescue retry return then unless until when while yield",
                values: "nil true false self super",
                word: Token::Title,
                operators: "= => ->",
                annotation: (Token::Property, Token::Property),
                ..WORDS
            },
        ),
        "sql" => marks(
            Marks {
                line_comments: &["--"],
                block_comment: Some(("/*", "*/")),
                strings: &["'"],
                escape: None,
            },
            Words {
                keywords: "action add admin after all alter analyze and any as authorization before begin between by cache cached called change characteristics column columns comment commit committed compression compute conflict connection constraint constraints copy create cross current cycle data database declare deferrable deferred definer delete delimiter distinct do drop duplicate each encoding encrypted end escape except exclude execute exists explain extended extension filter follows for force foreign format freeze from full function group groups having header if immediate in include increment index initially inner inout input insert instead intersect into invoker is isolation join key language lateral left level like limit lines location logged main match matched merge modify name names natural new no none not of off offset oid oids old on only optimize or order ordinality others outer over overwrite owned owner partition partitioned password plain precedes precision primary procedure program quote range read references referencing regclass regnamespace regproc regtype rename repeatable replace reset restart restricted return returning returns rewrite right role rollback row rows schema security select separator sequence serializable session set setof show similar snapshot some sort split stable start statement stdin storage stored support table tables tablespace tablets tblproperties ties to transaction trigger truncate uncached uncommitted union unload unsafe until update use user using vacuum valid value values variadic verbose version view virtual where while window with within without write zerofill zone case when then else materialized recursive temp temporary unlogged external parquet csv rcfile textfile orc avro jsonfile sequencefile volatile",
                values: "true false",
                types: "null int integer boolean binary varbinary image bit inet character smallserial serial bigserial smallint mediumint bigint tinyint decimal float double numeric real money smallmoney char nchar varchar nvarchar varying text string uuid json jsonb xml bytea enum date datetime time datetime2 datetimeoffset smalldatetime timestamp timestamptz geometry geography box2d box3d interval restrict unbounded unique cascade delayed high_priority low_priority ignore nothing check option local cascaded wait nowait metadata incremental bin_pack noscan stats statistics maxvalue minvalue",
                attributes: "asc desc terminated escaped unsigned nulls last delimited replication auto_increment default collate concurrently engine always generated preceding following first current_timestamp immutable atomic parallel leakproof safe cost strict",
                ignore_case: true,
                member: Token::Variable,
                capital: Capital::Never,
                operators: "+ - * / % ^ := = < <= != >= > <>",
                // The query's patterns for numbers match none, so they keep the colour of a literal.
                number: Token::String,
                ..WORDS
            },
        ),
        "kotlin" => marks(
            SLASHES,
            Words {
                keywords: "abstract actual annotation break by catch class companion const constructor continue crossinline ~data do else enum expect external final finally for fun if import infix init inline inner interface internal lateinit noinline object open operator out override package private protected public reified return sealed suspend tailrec throw try typealias val value var vararg when where while",
                operator_words: "is in as",
                member: Token::Property,
                operators: "! != !== = == === > >= < <= || && + ++ += - -- -= * *= / /= % %= ?. ?: !! .. ->",
                annotation: (Token::Attribute, Token::Attribute),
                ..WORDS
            },
        ),
        "swift" => marks(
            SLASHES,
            Words {
                keywords: "actor associatedtype async await break case catch class continue convenience default defer deinit didSet do dynamic else enum extension fallthrough fileprivate final for func ~get guard if import in indirect infix init inout internal lazy let mutating nonisolated nonmutating open operator optional override postfix precedencegroup prefix private protocol public repeat required rethrows return ~set some static struct subscript switch throw throws try typealias unowned var weak where while willSet",
                operator_words: "as is",
                member: Token::Variable,
                operators: "+ - * / % = += -= *= /= < > << >> <= >= ++ -- ^ & && | || ~ %= != !== == === ? ?? -> ..< ... !",
                annotation: (Token::Attribute, Token::Attribute),
                ..WORDS
            },
        ),
        "dart" => marks(
            Marks {
                strings: &["\"\"\"", "'''", "\"", "'"],
                ..SLASHES
            },
            Words {
                keywords: "abstract as assert async await base break case catch class const continue covariant default deferred do dynamic else enum export extends extension external factory final finally for ~get if implements import in interface is late library mixin new ~of on operator part required rethrow return sealed ~set ~show static switch sync throw try typedef var when while with yield",
                types: "bool double int num void",
                key: Token::Property,
                operators: "+ - * / % = += -= *= /= < > <= >= == != && || ! ?? ??= ?. => ~/ & | ^ ~ << >> ++ --",
                annotation: (Token::Attribute, Token::Attribute),
                letters: "$",
                ..WORDS
            },
        ),
        "powershell" => marks(
            Marks {
                line_comments: &["#"],
                block_comment: Some(("<#", "#>")),
                strings: &["\"", "'"],
                escape: Some('`'),
            },
            Words {
                keywords: "begin break catch continue data do dynamicparam else elseif end exit filter finally for foreach function if in inlinescript parallel param process return sequence switch throw trap try until while workflow",
                values: "",
                ignore_case: true,
                word: Token::Plain,
                capital: Capital::Never,
                operator_words: "-as -ccontains -ceq -cge -cgt -cle -clike -clt -cmatch -cne -cnotcontains -cnotlike -cnotmatch -contains -creplace -csplit -eq -ge -gt -icontains -ieq -ige -igt -ile -ilike -ilt -imatch -in -ine -inotcontains -inotlike -inotmatch -ireplace -is -isnot -isplit -join -le -like -lt -match -ne -notcontains -notin -notlike -notmatch -replace -shl -shr -split -and -or -xor -band -bor -bxor -not",
                operators: "+ - / \\ % * ..",
                letters: "-",
                ..WORDS
            },
        ),
        "dockerfile" => marks(
            Marks {
                line_comments: &["#"],
                block_comment: None,
                strings: &["\"", "'"],
                escape: Some('\\'),
            },
            Words {
                keywords: "FROM AS RUN CMD LABEL EXPOSE ENV ADD COPY ENTRYPOINT VOLUME USER WORKDIR ARG ONBUILD STOPSIGNAL HEALTHCHECK SHELL MAINTAINER CROSS_BUILD",
                values: "",
                word: Token::Plain,
                call: Token::Plain,
                member: Token::Plain,
                capital: Capital::Never,
                operators: "",
                number: Token::Plain,
                letters: "-",
                ..WORDS
            },
        ),
        "toml" => marks(
            Marks {
                line_comments: &["#"],
                block_comment: None,
                strings: &["\"\"\"", "'''", "\"", "'"],
                escape: Some('\\'),
            },
            Words {
                values: "true false",
                word: Token::Property,
                call: Token::Property,
                capital: Capital::Never,
                operators: "=",
                letters: "-",
                ..WORDS
            },
        ),
        "json" => marks(
            Marks {
                line_comments: &["//"],
                block_comment: Some(("/*", "*/")),
                strings: &["\""],
                escape: Some('\\'),
            },
            Words {
                values: "true false null",
                word: Token::Plain,
                call: Token::Plain,
                member: Token::Plain,
                capital: Capital::Never,
                operators: "",
                ..WORDS
            },
        ),
        _ => None,
    }
}

/// The grammars read by the scopes of a syntax alone, with its name in the default set.
pub fn scoped(grammar: &str) -> Option<&'static str> {
    Some(match grammar {
        "bash" | "zsh" => "Bourne Again Shell (bash)",
        "batch" => "Batch File",
        "clojure" => "Clojure",
        "commonlisp" | "elisp" | "scheme" => "Lisp",
        "css" | "scss" => "CSS",
        "d" => "D",
        "dot" => "Graphviz (DOT)",
        "erlang" => "Erlang",
        "groovy" => "Groovy",
        "haskell" => "Haskell",
        "html" | "svelte" | "vue" => "HTML",
        "matlab" => "MATLAB",
        "ocaml" => "OCaml",
        "perl" => "Perl",
        "r" => "R",
        "scala" => "Scala",
        "xml" => "XML",
        "yaml" => "YAML",
        _ => return None,
    })
}
