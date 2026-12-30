//! **The declaration**: one Turtle file naming the apps a host runs.
//!
//! The file holds two kinds of node. An `rt:App` (and the blank nodes it encloses) is the
//! runtime's own vocabulary, read here: the artifact by pinned digest, the world, the import
//! bindings, which exports are writes, whether the app is pure, and its grant CEILING. Every
//! other triple is the arrangement (the routes), in core's `ik:` vocabulary, and is read by core's
//! bounded reader (`Topology::from_turtle`), never by a second one: it is handed to core as
//! N-Triples, triple for triple.
//!
//! **A declaration names authority it may hold; it never grants any.** A ceiling only narrows
//! what the config home grants (see [`crate::grants`]).
//!
//! The shape the runtime's terms follow is `shapes/declaration.shacl.ttl`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ikigai_core::{DeclarationError, Topology, Verb};
use ikigai_runtime::ArtifactDigest;
use ikigai_runtime_wasmtime::component::{ImportBindings, World};
use ikigai_runtime_wasmtime::parse_digest;
use oxrdf::{NamedOrBlankNode, Term, Triple};

/// The runtime's own namespace: the terms a declaration needs beyond core's `ik:`.
pub const RT: &str = "https://ikigai-rs.dev/ns/runtime#";

/// Core's namespace: an import's verb is written `ik:verb "Source"`, as core's plans write it.
pub const IK: &str = "https://ikigai-rs.dev/ns#";

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";
const XSD_BOOLEAN: &str = "http://www.w3.org/2001/XMLSchema#boolean";

/// **How large a declaration file may be**, in bytes. A larger file is refused before it is
/// parsed. Core's own bounds (depth, nodes, text) then hold the arrangement inside it.
pub const MAX_DECLARATION_BYTES: usize = 1024 * 1024;

/// **How many apps one declaration may name.**
pub const MAX_APPS: usize = 256;

/// **How many triples one declaration may hold** before anything is read from them. Bounds the
/// runtime's part of the file the way core's node bound holds the arrangement.
pub const MAX_TRIPLES: usize = 65_536;

/// One app, as the declaration states it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppDeclaration {
    /// The node the app is declared under.
    pub node: String,
    /// The mount name, `{app}` in `urn:runtime:app:{app}:…`.
    pub name: String,
    /// The artifact, by pinned digest.
    pub artifact: ArtifactDigest,
    /// The world it runs in.
    pub world: World,
    /// Its import bindings, each `(import, verb, target)`, in the order of the import name.
    pub imports: Vec<(String, Verb, String)>,
    /// The projected URNs that are writes (Sinks).
    pub writes: BTreeSet<String>,
    /// Whether its exports are pure functions of their inputs.
    pub pure: bool,
    /// The grant ceiling: the most it may hold. Empty when the declaration states none, which
    /// means it holds nothing.
    pub ceiling: BTreeSet<String>,
}

impl AppDeclaration {
    /// The import bindings, as the component tier takes them.
    pub fn bindings(&self) -> Result<ImportBindings, ikigai_core::Error> {
        self.imports
            .iter()
            .try_fold(ImportBindings::new(), |b, (import, verb, target)| {
                b.bind(import, *verb, target)
            })
    }
}

/// A whole declaration: its apps by name, and the arrangement, if it states one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Declaration {
    pub apps: BTreeMap<String, AppDeclaration>,
    pub arrangement: Option<Topology>,
}

/// Why a declaration was refused. Every message is one plain sentence naming the node or the
/// term it is about.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum DeclError {
    /// The file is past [`MAX_DECLARATION_BYTES`], [`MAX_TRIPLES`] or [`MAX_APPS`].
    TooLarge { what: &'static str, limit: usize },
    /// The file is not Turtle.
    NotTurtle(String),
    /// A node of the runtime's vocabulary is wrong: a term missing, stated twice, unknown, or
    /// with the wrong kind of value.
    Malformed { node: String, reason: String },
    /// An app names a signed bundle, which this host does not run yet.
    SignedBundle { node: String, bundle: String },
    /// Two apps share a name.
    DuplicateApp { name: String },
    /// Core refused the arrangement.
    Arrangement(DeclarationError),
}

impl fmt::Display for DeclError {
    /// Escaped whole: a node, a name or a scope from the file never prints a control, a
    /// direction or a zero-width character.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&escape(&self.unescaped()))
    }
}

impl DeclError {
    fn unescaped(&self) -> String {
        use std::fmt::Write;
        let mut out = String::new();
        let f = &mut out;
        let _ = match self {
            DeclError::TooLarge { what, limit } => write!(
                f,
                "the declaration is refused whole: it has more than {limit} {what}"
            ),
            DeclError::NotTurtle(why) => write!(f, "the declaration is not Turtle: {why}"),
            DeclError::Malformed { node, reason } => write!(f, "at <{node}>: {reason}"),
            DeclError::SignedBundle { node, bundle } => write!(
                f,
                "at <{node}>: the app names the signed bundle \"{bundle}\", and signed bundles \
                 are not supported yet; name the artifact by its digest with rt:artifact"
            ),
            DeclError::DuplicateApp { name } => write!(
                f,
                "two apps are named \"{name}\"; each app needs its own name"
            ),
            DeclError::Arrangement(e) => write!(f, "the routes: {e}"),
        };
        out
    }
}

impl std::error::Error for DeclError {}

fn malformed(node: &str, reason: impl Into<String>) -> DeclError {
    DeclError::Malformed {
        node: node.to_string(),
        reason: reason.into(),
    }
}

fn short(iri: &str) -> String {
    match (iri.strip_prefix(RT), iri.strip_prefix(IK)) {
        (Some(local), _) => format!("rt:{local}"),
        (_, Some(local)) => format!("ik:{local}"),
        _ => format!("<{}>", escape(iri)),
    }
}

/// No control character (C0, DEL, C1) anywhere in `text`.
pub fn plain_text(text: &str) -> bool {
    !text.chars().any(char::is_control)
}

/// A scope, function or URN: no control character and no whitespace.
pub fn plain_word(text: &str) -> bool {
    !text.is_empty() && !text.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// A character that changes the direction of text or takes no width: refused in a name, since
/// it makes a printed name read as another.
pub fn invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
        | '\u{180B}'..='\u{180F}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}'
        | '\u{FFA0}' | '\u{FFF0}'..='\u{FFFB}' | '\u{E0000}'..='\u{E0FFF}')
}

/// **Every value and error printed** goes through here: a control character, a direction or a
/// zero-width character, a line or paragraph separator (U+2028, U+2029) or an interlinear
/// annotation mark (U+FFF9 to U+FFFB) is written as `\u{…}`, so text from a file can neither start a line of
/// its own nor send the terminal an escape. A newline is the printer's, never the value's.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() || invisible(c) || matches!(c, '\u{2028}' | '\u{2029}') {
            out += &format!("\\u{{{:04x}}}", c as u32);
        } else {
            out.push(c);
        }
    }
    out
}

fn subject_key(s: &NamedOrBlankNode) -> String {
    match s {
        NamedOrBlankNode::NamedNode(n) => n.as_str().to_string(),
        NamedOrBlankNode::BlankNode(b) => format!("_:{}", b.as_str()),
    }
}

fn term_key(t: &Term) -> Option<String> {
    match t {
        Term::NamedNode(n) => Some(n.as_str().to_string()),
        Term::BlankNode(b) => Some(format!("_:{}", b.as_str())),
        _ => None,
    }
}

/// The runtime's part of the graph, by subject, with a mark on every triple read.
struct Part {
    by_subject: BTreeMap<String, Vec<(String, Term, bool)>>,
}

impl Part {
    fn take(&mut self, s: &str, p: &str) -> Vec<Term> {
        let mut out = Vec::new();
        if let Some(triples) = self.by_subject.get_mut(s) {
            for (pred, object, used) in triples.iter_mut() {
                if pred == p {
                    *used = true;
                    out.push(object.clone());
                }
            }
        }
        out
    }

    fn optional(&mut self, s: &str, local: &str) -> Result<Option<Term>, DeclError> {
        let mut objects = self.take(s, &format!("{RT}{local}"));
        match objects.len() {
            0 => Ok(None),
            1 => Ok(Some(objects.remove(0))),
            n => Err(malformed(
                s,
                format!("rt:{local} is stated {n} times; state it once"),
            )),
        }
    }

    fn optional_iri(&mut self, s: &str, iri: &str, said: &str) -> Result<Option<Term>, DeclError> {
        let mut objects = self.take(s, iri);
        match objects.len() {
            0 => Ok(None),
            1 => Ok(Some(objects.remove(0))),
            n => Err(malformed(
                s,
                format!("{said} is stated {n} times; state it once"),
            )),
        }
    }

    fn one(&mut self, s: &str, local: &str) -> Result<Term, DeclError> {
        self.optional(s, local)?
            .ok_or_else(|| malformed(s, format!("rt:{local} is missing")))
    }

    fn string(s: &str, local: &str, term: Term) -> Result<String, DeclError> {
        match term {
            Term::Literal(l) if l.language().is_none() && l.datatype().as_str() == XSD_STRING => {
                Ok(l.value().to_string())
            }
            other => Err(malformed(
                s,
                format!("rt:{local} is not a plain string: {other}"),
            )),
        }
    }

    fn iri(s: &str, local: &str, term: Term) -> Result<String, DeclError> {
        match term {
            Term::NamedNode(n) => Ok(n.into_string()),
            other => Err(malformed(s, format!("rt:{local} is not an IRI: {other}"))),
        }
    }

    /// Refuse any triple about `s` nothing has read.
    fn no_more(&self, s: &str) -> Result<(), DeclError> {
        for (p, o, used) in self.by_subject.get(s).map(Vec::as_slice).unwrap_or(&[]) {
            if !used {
                return Err(malformed(
                    s,
                    format!(
                        "{} {o} is not a term an app takes (see shapes/declaration.shacl.ttl)",
                        short(p)
                    ),
                ));
            }
        }
        Ok(())
    }
}

/// **Read a declaration** from its Turtle text, refusing it whole for anything wrong.
pub fn parse(turtle: &str) -> Result<Declaration, DeclError> {
    if turtle.len() > MAX_DECLARATION_BYTES {
        return Err(DeclError::TooLarge {
            what: "bytes",
            limit: MAX_DECLARATION_BYTES,
        });
    }
    let mut triples: Vec<Triple> = Vec::new();
    let mut seen = BTreeSet::new();
    for triple in oxttl::TurtleParser::new().for_reader(turtle.as_bytes()) {
        let triple = triple.map_err(|e| DeclError::NotTurtle(e.to_string()))?;
        if seen.insert(triple.to_string()) {
            if triples.len() == MAX_TRIPLES {
                return Err(DeclError::TooLarge {
                    what: "triples",
                    limit: MAX_TRIPLES,
                });
            }
            triples.push(triple);
        }
    }

    // Which subjects are the runtime's: every node typed rt:App, and every blank node (core
    // takes none, so a blank node is either an app's import or an error this reader names).
    let rt_type = format!("{RT}App");
    let apps: BTreeSet<String> = triples
        .iter()
        .filter(|t| {
            t.predicate.as_str() == RDF_TYPE
                && matches!(&t.object, Term::NamedNode(n) if n.as_str() == rt_type)
        })
        .map(|t| subject_key(&t.subject))
        .collect();
    if apps.len() > MAX_APPS {
        return Err(DeclError::TooLarge {
            what: "apps",
            limit: MAX_APPS,
        });
    }

    for app in &apps {
        if app.starts_with("_:") {
            return Err(malformed(
                app,
                "an app is a blank node; name each app with an IRI, for example <urn:example:app:calc>",
            ));
        }
    }
    // The nodes an app's rt:import names, blank or IRI: theirs are the runtime's triples too.
    let import_iri = format!("{RT}import");
    let import_nodes: BTreeSet<String> = triples
        .iter()
        .filter(|t| t.predicate.as_str() == import_iri && apps.contains(&subject_key(&t.subject)))
        .filter_map(|t| term_key(&t.object))
        .collect();

    let mut part = Part {
        by_subject: BTreeMap::new(),
    };
    let mut arrangement = String::new();
    for t in &triples {
        let s = subject_key(&t.subject);
        if apps.contains(&s)
            || import_nodes.contains(&s)
            || matches!(t.subject, NamedOrBlankNode::BlankNode(_))
        {
            part.by_subject.entry(s).or_default().push((
                t.predicate.as_str().to_string(),
                t.object.clone(),
                false,
            ));
        } else {
            arrangement.push_str(&t.to_string());
            arrangement.push_str(" .\n");
        }
    }

    let mut declared = BTreeMap::new();
    for node in &apps {
        let app = read_app(&mut part, node)?;
        if declared.contains_key(&app.name) {
            return Err(DeclError::DuplicateApp { name: app.name });
        }
        declared.insert(app.name.clone(), app);
    }
    // A blank node no app encloses.
    for (s, triples) in &part.by_subject {
        if triples.iter().any(|(_, _, used)| !used) && !apps.contains(s) {
            return Err(malformed(
                s,
                "a blank node no app encloses; every node of the routes is an IRI",
            ));
        }
    }

    let arrangement = if arrangement.is_empty() {
        None
    } else {
        Some(Topology::from_turtle(&arrangement).map_err(DeclError::Arrangement)?)
    };
    Ok(Declaration {
        apps: declared,
        arrangement,
    })
}

fn read_app(part: &mut Part, node: &str) -> Result<AppDeclaration, DeclError> {
    part.take(node, RDF_TYPE);
    let name = Part::string(node, "name", part.one(node, "name")?)?;
    if name.is_empty()
        || name.contains([':', '/'])
        || !plain_word(&name)
        || name.chars().any(invisible)
        || ikigai_core::encode_name(&name) != name
    {
        return Err(malformed(
            node,
            format!(
                "rt:name \"{name}\" is not one name segment (no colon, slash, space, control, \
                 direction or zero-width character); an app answers under \
                 urn:runtime:app:{{name}}:"
            ),
        ));
    }
    if let Some(bundle) = part.optional(node, "bundle")? {
        let bundle = Part::string(node, "bundle", bundle)?;
        return Err(DeclError::SignedBundle {
            node: node.to_string(),
            bundle,
        });
    }
    let digest = Part::string(node, "artifact", part.one(node, "artifact")?)?;
    let artifact = parse_digest(&digest).map_err(|e| {
        malformed(
            node,
            format!("rt:artifact \"{digest}\" is not a pinned digest: {e}"),
        )
    })?;
    let world = match part.optional(node, "world")? {
        None => World::Endpoint,
        Some(term) => {
            let iri = Part::iri(node, "world", term)?;
            match iri.strip_prefix(RT) {
                Some("EndpointWorld") => World::Endpoint,
                Some("AppWorld") => World::App,
                _ => {
                    return Err(malformed(
                        node,
                        format!(
                            "rt:world {} is not a world; write rt:EndpointWorld or rt:AppWorld",
                            short(&iri)
                        ),
                    ))
                }
            }
        }
    };
    let pure = match part.optional(node, "pure")? {
        None => false,
        Some(Term::Literal(l)) if l.datatype().as_str() == XSD_BOOLEAN => match l.value() {
            "true" | "1" => true,
            "false" | "0" => false,
            other => {
                return Err(malformed(
                    node,
                    format!("rt:pure \"{other}\" is not a boolean"),
                ))
            }
        },
        Some(other) => {
            return Err(malformed(
                node,
                format!("rt:pure is not true or false: {other}"),
            ))
        }
    };
    let mut ceiling = BTreeSet::new();
    for term in part.take(node, &format!("{RT}ceiling")) {
        let scope = Part::string(node, "ceiling", term)?;
        if !scope.starts_with("urn:cap:") || !plain_word(&scope) {
            return Err(malformed(
                node,
                format!(
                    "rt:ceiling \"{}\" is not a urn:cap: scope with no space or control character",
                    escape(&scope)
                ),
            ));
        }
        ceiling.insert(scope);
    }
    let mut writes = BTreeSet::new();
    for term in part.take(node, &format!("{RT}write")) {
        let urn = Part::iri(node, "write", term)?;
        if !urn.starts_with(&format!("urn:runtime:app:{name}:")) || !plain_word(&urn) {
            return Err(malformed(
                node,
                format!(
                    "rt:write <{urn}> is not one of this app's exports, which answer under \
                     urn:runtime:app:{name}:"
                ),
            ));
        }
        writes.insert(urn);
    }
    let mut imports = Vec::new();
    for term in part.take(node, &format!("{RT}import")) {
        let Some(key) = term_key(&term) else {
            return Err(malformed(node, format!("rt:import is not a node: {term}")));
        };
        // An import node may say what it is: `a rt:Import`, and nothing else.
        for ty in part.take(&key, RDF_TYPE) {
            if !matches!(&ty, Term::NamedNode(n) if n.as_str() == format!("{RT}Import")) {
                return Err(malformed(
                    &key,
                    format!("an import is typed {ty}; an import is a rt:Import"),
                ));
            }
        }
        let function = Part::string(&key, "function", part.one(&key, "function")?)?;
        if !plain_word(&function) {
            return Err(malformed(
                &key,
                format!(
                    "rt:function \"{}\" holds a space or a control character",
                    escape(&function)
                ),
            ));
        }
        let verb_term = part.optional_iri(&key, &format!("{IK}verb"), "ik:verb")?;
        let verb = match verb_term {
            Some(Term::Literal(l))
                if l.language().is_none() && l.datatype().as_str() == XSD_STRING =>
            {
                match l.value() {
                    "Source" => Verb::Source,
                    "Sink" => Verb::Sink,
                    "Exists" => Verb::Exists,
                    "Delete" => Verb::Delete,
                    other => {
                        return Err(malformed(
                            &key,
                            format!(
                                "ik:verb \"{}\" is not a verb; write \"Source\", \"Sink\", \
                                 \"Exists\" or \"Delete\"",
                                escape(other)
                            ),
                        ))
                    }
                }
            }
            Some(other) => {
                return Err(malformed(
                    &key,
                    format!("ik:verb is not a plain string such as \"Source\": {other}"),
                ))
            }
            None => return Err(malformed(&key, "ik:verb is missing")),
        };
        let target = Part::iri(&key, "target", part.one(&key, "target")?)?;
        part.no_more(&key)?;
        imports.push((function, verb, target));
    }
    imports.sort_by(|a, b| a.0.cmp(&b.0));
    part.no_more(node)?;
    let app = AppDeclaration {
        node: node.to_string(),
        name,
        artifact,
        world,
        imports,
        writes,
        pure,
        ceiling,
    };
    app.bindings()
        .map_err(|e| malformed(node, format!("rt:import: {}", plain_error(&e))))?;
    Ok(app)
}

/// An `ikigai_core::Error` as one plain sentence, without the Rust variant name.
pub fn plain_error(e: &ikigai_core::Error) -> String {
    match e {
        ikigai_core::Error::InvalidArgument { name, detail } => format!("{name}: {detail}"),
        ikigai_core::Error::Conflict(m) => m.clone(),
        other => other.to_string(),
    }
}

/// The plain name of a verb, as the declaration's terms spell it.
pub fn verb_name(verb: Verb) -> &'static str {
    match verb {
        Verb::Source => "Source",
        Verb::Sink => "Sink",
        Verb::Exists => "Exists",
        Verb::Delete => "Delete",
        Verb::Meta => "Meta",
    }
}

/// The plain name of a world.
pub fn world_name(world: World) -> &'static str {
    match world {
        World::Endpoint => "endpoint (no WASI authority)",
        World::App => "app (the WASI its grant unlocks)",
    }
}
