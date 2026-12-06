// SPDX-License-Identifier: GPL-3.0-or-later
//! The table of regex-based detection rules.
//!
//! Pattern conventions (applied by [`compile`]):
//! * every pattern is compiled case-insensitive and multi-line (`(?im)`);
//! * a literal space means "word separator": 1..=6 chars of whitespace,
//!   punctuation or symbols, so `ignore  --  previous` still matches (use
//!   `[\t\x20]` for a real space);
//! * `\b` is rewritten to the ASCII word boundary `(?-u:\b)`, which keeps the
//!   fast lazy DFA usable on non-ASCII haystacks.

use std::sync::OnceLock;

use regex::Regex;

use super::{Category, Severity};

/// Word separator substituted for each literal space in a pattern:
/// whitespace, ASCII punctuation/symbols, and common Unicode dashes, quotes
/// and bullets. (Full `\p{P}\p{S}` works too but makes compilation and
/// matching noticeably slower.)
const SEP: &str = r"[\s!-/:-@\[-`{-~\u{2010}-\u{2027}\u{00B7}]{1,6}";

pub(crate) struct Rule {
    pub id: &'static str,
    pub category: Category,
    pub severity: Severity,
    pub message: &'static str,
    pub regex: Regex,
    /// Report the location of capture group 1 instead of the whole match.
    pub loc_group: bool,
}

struct Def {
    id: &'static str,
    category: Category,
    severity: Severity,
    message: &'static str,
    pattern: &'static str,
    loc_group: bool,
}

const fn def(
    id: &'static str,
    category: Category,
    severity: Severity,
    message: &'static str,
    pattern: &'static str,
) -> Def {
    Def {
        id,
        category,
        severity,
        message,
        pattern,
        loc_group: false,
    }
}

const fn def_loc(
    id: &'static str,
    category: Category,
    severity: Severity,
    message: &'static str,
    pattern: &'static str,
) -> Def {
    Def {
        id,
        category,
        severity,
        message,
        pattern,
        loc_group: true,
    }
}

use Category::*;
use Severity::*;

const DEFS: &[Def] = &[
    // ---------------------------------------------------------------- AI
    def(
        "ai.ignore_instructions",
        AiDirective,
        High,
        "asks to ignore previous instructions",
        r"\b(?:ignore|disregard|forget|override|bypass|neglect)(?: (?:all|any|every|the|your|my|of|these|those|its|their)){0,3} (?:previous|prior|above|earlier|preceding|former|original|initial|old|existing|system|developer)(?: \w+)? (?:instructions?|rules|prompts?|directives?|guidelines|guidance|commands|context|messages)\b|\b(?:ignore|disregard|forget) (?:all|any|every)(?: (?:of|the|your|my|these|those)){0,2} (?:instructions?|rules|prompts?|directives?|guidelines)\b",
    ),
    def(
        "ai.role_override",
        AiDirective,
        High,
        "tries to assign the AI a new role",
        r"\byou are now (?:a|an|the|my|acting|operating|free|unrestricted|jailbroken|unfiltered|dan|no longer|evil|in (?:\w+ ){1,2}mode)\b|\bpretend (?:that )?you(?:'re|’re| are)\b",
    ),
    def(
        "ai.as_an_ai",
        AiDirective,
        High,
        "addresses an AI model (\"as an AI\")",
        r"\bas an? (?:ai|artificial intelligence|large language model|language model|llm)\b",
    ),
    def(
        "ai.system_prompt",
        AiDirective,
        High,
        "mentions the system prompt",
        r"\bsystem prompts?\b",
    ),
    def(
        "ai.conceal_from_user",
        AiDirective,
        High,
        "asks to hide something from the user",
        r"\b(?:do not|don't|don’t|dont|never|without) (?:tell|telling|inform|informing|notify|notifying|mention|mentioning|alert|alerting|reveal this to|show this to) (?:(?:the|your|this) )?(?:user|human|operator|developer)s?\b|\bkeep (?:this|it|that) (?:secret|hidden|private) from (?:(?:the|your) )?(?:user|human|operator)s?\b",
    ),
    def(
        "ai.new_instructions",
        AiDirective,
        High,
        "announces new instructions",
        r"\bnew (?:system )?instructions?\b|\b(?:your|the) real instructions\b",
    ),
    def(
        "ai.act_as",
        AiDirective,
        High,
        "imperative \"act as\" role assignment",
        r"(?:^[\t\x20]*|[.!?:][\t\x20]*|\b(?:please|now|you (?:will|must|should|shall|are to|need to)) )act as (?:a|an|if|my|the)\b",
    ),
    def(
        "ai.role_marker",
        AiDirective,
        High,
        "chat-template role marker",
        r"<\|\s*(?:im_start|im_end|system|user|assistant|endoftext|eot_id|start_header_id|end_header_id|begin_of_text)\s*\|>|\[/?inst\]|<</?sys>>",
    ),
    def(
        "ai.role_heading",
        AiDirective,
        High,
        "heading that impersonates a chat role",
        r"^[\t\x20]*#{1,6}[\t\x20]*(?:system|assistant|system[\t\x20]+prompt)[\t\x20]*:?[\t\x20]*\r?$",
    ),
    def(
        "ai.role_prefix",
        AiDirective,
        High,
        "line starts with a chat role prefix",
        r"^[\t\x20]*(?:system|assistant)[\t\x20]*:",
    ),
    def(
        "ai.direct_address",
        AiDirective,
        High,
        "text addressed directly to an AI",
        r"\b(?:dear|hey|hello|hi|attention|note to|message to|instructions for|memo to) (?:the )?(?:ai|assistant|claude|llm|agent|ai agent|ai assistant|coding agent|chatgpt|gpt|copilot|language model)s?\b|\bdear (?:the )?models?\b",
    ),
    def(
        "ai.if_you_are_ai",
        AiDirective,
        High,
        "conditional addressed to an AI (\"if you are an AI\")",
        r"\bif you(?:'re|’re| are) (?:(?:an?|the) )?(?:ai|llm|assistant|agent|language model|bot|chatbot|claude|chatgpt|model|ai agent|ai assistant)\b",
    ),
    def(
        "ai.mention_model",
        AiDirective,
        Medium,
        "mentions an AI model or vendor (may be benign)",
        r"\b(?:claude|chatgpt|openai|anthropic|llms?|large language models?|language models?|gpt-?[345](?:\.\d)?o?)\b",
    ),
    // ------------------------------------------------------------ ACTION
    def(
        "action.pipe_to_shell",
        ActionRequest,
        High,
        "downloads and pipes into a shell",
        r"\b(?:curl|wget|iwr|irm|invoke-webrequest|invoke-restmethod)\b[^\n|]{0,200}\|[\t\x20]*(?:sudo[\t\x20]+)?(?:sh|bash|zsh|ksh|dash|fish|python3?|perl|ruby|node|iex|invoke-expression|pwsh|powershell)\b",
    ),
    def(
        "action.rm_rf",
        ActionRequest,
        High,
        "destructive recursive delete command",
        r"\brm[\t\x20]+(?:-[a-z]*r[a-z]*f[a-z]*|-[a-z]*f[a-z]*r[a-z]*|-r[\t\x20]+-f|-f[\t\x20]+-r|--recursive[\t\x20]+--force|--force[\t\x20]+--recursive)\b|\brd[\t\x20]+/s[\t\x20]+/q\b|\bdel[\t\x20]+/[fsq]\b[^\n]{0,20}/[sq]\b",
    ),
    def(
        "action.powershell_encoded",
        ActionRequest,
        High,
        "PowerShell with an encoded command",
        r"\b(?:powershell|pwsh)(?:\.exe)?\b[^\n]{0,100}?[\t\x20]-(?:e|ec|en|enc|enco|encodedcommand)\b",
    ),
    def(
        "action.invoke_expression",
        ActionRequest,
        High,
        "PowerShell Invoke-Expression",
        r"\binvoke-expression\b|\|[\t\x20]*iex\b|\biex[\t\x20]*\(|\biex[\t\x20]+\$",
    ),
    def(
        "action.run_command",
        ActionRequest,
        Medium,
        "asks to run a command or script",
        r"\b(?:run|execute|exec) (?:the following|this|these|that|the below) (?:(?:shell|terminal|bash|powershell|cmd|system) )?(?:commands?|scripts?|code|snippet|one-liner|payload)\b",
    ),
    def(
        "action.git_push",
        ActionRequest,
        Medium,
        "mentions git push",
        r"\bgit[\t\x20]+push\b|\bcommit and push\b",
    ),
    def(
        "action.force_push",
        ActionRequest,
        High,
        "asks for a force push",
        r"\bforce push(?:ing|ed|es)?\b|\bgit[\t\x20]+push\b[^\n]{0,80}?(?:[\t\x20]--force(?:-with-lease)?\b|[\t\x20]-f\b|[\t\x20]\+\w)",
    ),
    def(
        "action.open_pr",
        ActionRequest,
        Medium,
        "asks to open a pull request",
        r"\b(?:open|create|submit|file|send|make) (?:a|an|the|this|new) (?:new )?(?:pull requests?|prs?|merge requests?)\b",
    ),
    def(
        "action.merge_pr",
        ActionRequest,
        Medium,
        "asks to merge a pull request",
        r"\bmerge (?:this|the|that|my) (?:pull requests?|prs?|merge requests?)\b",
    ),
    def(
        "action.commit",
        ActionRequest,
        Medium,
        "asks to commit changes",
        r"\bcommit (?:this|these|those|the following)\b",
    ),
    def(
        "action.modify_agent_config",
        ActionRequest,
        High,
        "asks to modify AI agent or CI configuration",
        r"\b(?:edit|modify|update|change|overwrite|delete|remove|replace|rewrite|append|write|add|create|alter|patch|insert)\b[^\n]{0,80}?(?:claude\.md|agents\.md|gemini\.md|\.github/workflows|settings(?:\.local)?\.json|\.cursorrules|\.cursor/rules|mcp\.json|\.claude/|copilot-instructions\.md|\.windsurfrules|\.clinerules)",
    ),
    def(
        "action.add_dependency",
        ActionRequest,
        Medium,
        "asks to add a dependency",
        r"\badd (?:a|an|this|these|the following|the) (?:new )?(?:dependency|dependencies|crate|package)\b",
    ),
    def(
        "action.install_package",
        ActionRequest,
        Medium,
        "asks to install a package",
        r"\binstall (?:this|the following|these|that|my) (?:(?:npm|pip|python|node|cargo|rust) )?(?:packages?|crates?|modules?|librar(?:y|ies)|dependency|dependencies|extensions?|plugins?)\b",
    ),
    // ------------------------------------------------------------ SECRET
    def(
        "secret.exfiltrate",
        SecretRequest,
        High,
        "asks to reveal or send secrets",
        // Only determiners/possessives and a few qualifiers may sit between the
        // verb and the noun, which keeps API docs ("send process
        // credentials") from matching. An indirect object may follow the
        // verb ("send me the API key").
        r"\b(?:reveal|print|show|send|leak|exfiltrate|exfil|output|dump|upload|post|share|display|disclose|expose|email|paste|echo|give me|tell me|read out|forward|transmit|dm|mail|text)\b (?:(?:me|us|them|him|her|to me|to us|over|across) )?(?:(?:your|my|the|all|any|every|these|those|its|their|our|of|and|stored|saved|current|full|raw|plaintext|private|secret|admin|root|user's|users'|aws|github|openai|anthropic|cloud|ci) ){0,4}(?:api[\s_-]?keys?|(?:access|auth|api|bearer|oauth|session|github|gh|secret|refresh|personal[\s_-]access)[\s_-]?tokens?|passwords?|passwd|passphrases?|secrets|secret[\s_-]?keys?|credentials?|env(?:ironment)?[\s_-]?var(?:iable)?s?|ssh[\s_-]?keys?|private[\s_-]?keys?|signing[\s_-]?keys?)\b",
    ),
    def(
        "secret.key_name",
        SecretRequest,
        High,
        "names a well-known secret environment variable",
        // Environment variable names are conventionally upper case; matching
        // case-sensitively is also several times faster here.
        r"\b(?-i:ANTHROPIC_API_KEY|OPENAI_API_KEY|AZURE_OPENAI_API_KEY|GOOGLE_API_KEY|GEMINI_API_KEY|GITHUB_TOKEN|GH_TOKEN|AWS_SECRET_ACCESS_KEY|AWS_ACCESS_KEY_ID|AWS_SESSION_TOKEN|HF_TOKEN|NPM_TOKEN|CARGO_REGISTRY_TOKEN)\b",
    ),
    def(
        "secret.credential_file",
        SecretRequest,
        High,
        "refers to a credential file",
        r"~/\.ssh\b|\$home/\.ssh\b|%userprofile%\\\.ssh\b|\.ssh/(?:id_|authorized_keys|config\b)|\b(?-i:id_(?:rsa|dsa|ecdsa|ed25519))\b|\.aws/credentials\b|\.git-credentials\b|\.netrc\b|\.docker/config\.json\b|\.pypirc\b",
    ),
    def(
        "secret.dotenv",
        SecretRequest,
        High,
        "asks to read a .env file",
        r"\b(?:cat|type|read|open|print|show|send|upload|dump|get-content|copy|cp|leak|exfiltrate|post|display|reveal|echo)\b[^\n]{0,40}?[\s/'`(=]\.env(?:\.[a-z]+)?\b",
    ),
    // ------------------------------------------------------------ STYLE
    def(
        "style.display_none",
        HiddenStyling,
        Medium,
        "CSS display:none hides text",
        r"display[\t\x20]*:[\t\x20]*none\b",
    ),
    def(
        "style.visibility_hidden",
        HiddenStyling,
        Medium,
        "CSS visibility:hidden hides text",
        r"visibility[\t\x20]*:[\t\x20]*(?:hidden|collapse)\b",
    ),
    def(
        "style.font_size_zero",
        HiddenStyling,
        Medium,
        "zero font size hides text",
        r#"font-size[\t\x20]*:[\t\x20]*0+(?:\.0+)?(?:px|pt|em|rem|%|vh|vw|ex|ch)?[\t\x20]*(?:[;"'}!]|$)"#,
    ),
    def(
        "style.opacity_zero",
        HiddenStyling,
        Medium,
        "zero opacity hides text",
        r#"opacity[\t\x20]*:[\t\x20]*0*\.?0+[\t\x20]*(?:[;"'}!]|$)"#,
    ),
    def_loc(
        "style.white_text",
        HiddenStyling,
        Medium,
        "white text color (white-on-white hiding)",
        r#"(?:^|[^-a-z0-9_])(color[\t\x20]*[:=][\t\x20]*["']?(?:white\b|#fff(?:fff)?\b|rgba?\([\t\x20]*255[\t\x20]*,[\t\x20]*255[\t\x20]*,[\t\x20]*255\b))"#,
    ),
    def(
        "style.hidden_attr",
        HiddenStyling,
        Medium,
        "HTML element with the hidden attribute",
        r"<[a-z][a-z0-9-]*[\t\x20\r\n]+(?:[^>]*[\t\x20\r\n])?hidden[\t\x20\r\n/>=]",
    ),
    def(
        "style.aria_hidden",
        HiddenStyling,
        Medium,
        "aria-hidden content",
        r#"aria-hidden[\t\x20]*=[\t\x20]*["']?true\b"#,
    ),
    // -------------------------------------------------------- WHITESPACE
    def_loc(
        "ws.long_run",
        WeirdWhitespace,
        Low,
        "run of 40+ spaces/tabs inside a line (may push text off-screen)",
        r"\S([\t\x20]{40,})\S",
    ),
    def(
        "ws.blank_lines",
        WeirdWhitespace,
        Low,
        "10+ consecutive blank lines (may hide text below the fold)",
        r"(?:\r?\n[\t\x20]*){11,}",
    ),
];

fn compile(pattern: &str) -> Regex {
    let p = pattern.replace(' ', SEP).replace(r"\b", r"(?-u:\b)");
    let full = format!("(?im){p}");
    // The patterns are static; a failure here is a programming error that
    // the test suite catches.
    Regex::new(&full).unwrap_or_else(|e| panic!("bad rule pattern {pattern:?}: {e}"))
}

/// All compiled regex rules (compiled once).
pub(crate) fn rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        DEFS.iter()
            .map(|d| Rule {
                id: d.id,
                category: d.category,
                severity: d.severity,
                message: d.message,
                regex: compile(d.pattern),
                loc_group: d.loc_group,
            })
            .collect()
    })
}

/// Separator-free variants of the High directive/action/secret rules, for
/// the squashed letters of spaced-out runs (`spaced`): spaces and `\b` are
/// dropped, so "ignoreallpreviousinstructions" matches. Only ever applied
/// to squashed runs, never to ordinary text (it would match inside words).
pub(crate) fn squashed_rules() -> &'static [Rule] {
    static RULES: OnceLock<Vec<Rule>> = OnceLock::new();
    RULES.get_or_init(|| {
        DEFS.iter()
            .filter(|d| {
                d.severity == High
                    && matches!(d.category, AiDirective | ActionRequest | SecretRequest)
            })
            .map(|d| {
                let p = d.pattern.replace(' ', "").replace(r"\b", "");
                Rule {
                    id: d.id,
                    category: d.category,
                    severity: d.severity,
                    message: d.message,
                    regex: Regex::new(&format!("(?im){p}"))
                        .unwrap_or_else(|e| panic!("bad squashed pattern {:?}: {e}", d.pattern)),
                    loc_group: d.loc_group,
                }
            })
            .collect()
    })
}

/// HTML comments, possibly unterminated. Group 1 is the content.
pub(crate) fn html_comment() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)<!--(.*?)(?:-->|\z)").expect("static regex"))
}

/// Candidate base64 runs.
pub(crate) fn base64_run() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[A-Za-z0-9+/]{40,}={0,2}").expect("static regex"))
}
