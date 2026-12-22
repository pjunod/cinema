//! A source census of the reach-arounds: production code that touches the
//! cluster's raw parts instead of asking [`crate::cluster`].
//!
//! It parses every production file under `src/` with `syn` (found through
//! `tests/support/rust_source_inventory.rs`, so a new file cannot hide), skips
//! `#[cfg(test)]` items, and counts per file and per [`Class`]:
//!
//! - a field access named `membership`, `replication` or `serving`, or the
//!   same names taken out by a pattern (`let AppState { membership, .. } =
//!   state;`) or moved by a shorthand field (`Foo { serving }`);
//! - a path naming one of [`TYPES`] or an alias of one, or any other path
//!   starting `hiqlite::`;
//! - a call to `PeerTransport::new`;
//! - a call, by name, to a membership manager method: its role ([`ROLE`]) and
//!   roster ([`ROSTER`]) answers, and every other public method of
//!   `MembershipManager` (`manager`), read from plurx-core's source less the
//!   names other types share ([`NOT_CLUSTER`]);
//! - a call to a function a read source declares returning a raw type
//!   (`accessor`), so a handle bound with an inferred type is counted where it
//!   is obtained. A raw type's own methods are not accessors: they need a raw
//!   receiver, which is counted where it is obtained.
//!
//! Macro bodies are not Rust syntax to `syn`, so their tokens are scanned for
//! the same spellings (`tokio::join!(self.membership.promote_learner(id), ..)`
//! counts). An item, statement or block under `#[cfg(test)]` or
//! `#[cfg(all(test, ..))]` is skipped; `any(test, ..)` is counted.
//!
//! What it counts: the production `src/` of this crate and of every other
//! `plurxd*` workspace crate except those [`UNCOUNTED`] names (none), as it
//! counted the whole daemon before the crate split. Another crate's files are
//! keyed `<crate>/<path>`. What it reads besides: the `pub` fields,
//! aliases and functions of every other workspace and vendored crate's
//! `src/` (each must parse). A crate this one's manifest does not name (as
//! OpenRaft, reached only through Hiqlite) cannot have its type parameters
//! chosen here, so its generic fields count as resolved. What it cannot see:
//! a raw handle reached only through a generic or trait-object receiver whose
//! method names are not the manager's, where nothing names, declares or
//! returns the raw type.
//!
//! Spellings are classified by what the sources declare ([`Declarations`]): a
//! field spelling counts unless every declaration of that name has a proven
//! type, a raw type counts through `use … as` and `type` aliases, a crate
//! enum's same-named variant is not the raw type, and a role or roster name
//! counts while plurx-core exposes the manager's inherent method of that
//! name.
//!
//! The facade itself has two backends (`Local` and, in a `cluster` build,
//! `Raft`). [`BACKEND_ONLY`] names the mechanisms only the Raft backend may
//! reach; a second scan holds `cluster.rs`'s ungated code to that.
//!
//! [`REACH_AROUNDS`] is empty and [`CEILING`] is 0 (slice 7d): the census is a
//! ban. Any site in any production file fails, naming its file and class.
//! `tests/operations/test_cluster_facade_ratchet.py` fails a change that
//! raises the ceiling.
//!
//! It is a source census: it counts spellings, not calls or cost.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use syn::visit::Visit;

mod source_inventory {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/support/rust_source_inventory.rs"
    ));
}

/// What a reach-around touches.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    /// `.membership`
    Membership,
    /// `.replication`
    Replication,
    /// `.serving`
    Serving,
    /// A path naming one of [`TYPES`].
    Type,
    /// Any other `hiqlite::` path.
    Hiqlite,
    /// `PeerTransport::new`
    Transport,
    /// A role method of [`ROLE`].
    Role,
    /// A roster method of [`ROSTER`].
    Roster,
    /// Any other public `MembershipManager` method, by name (derived from
    /// plurx-core's source, less [`NOT_CLUSTER`]).
    Manager,
    /// A call to a function a read source declares returning a raw type, so
    /// a raw handle bound with an inferred type is still counted.
    Accessor,
}

impl Class {
    const ALL: [Self; 10] = [
        Self::Membership,
        Self::Replication,
        Self::Serving,
        Self::Type,
        Self::Hiqlite,
        Self::Transport,
        Self::Role,
        Self::Roster,
        Self::Manager,
        Self::Accessor,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Membership => "membership",
            Self::Replication => "replication",
            Self::Serving => "serving",
            Self::Type => "type",
            Self::Hiqlite => "hiqlite",
            Self::Transport => "transport",
            Self::Role => "role",
            Self::Roster => "roster",
            Self::Manager => "manager",
            Self::Accessor => "accessor",
        }
    }

    fn field(name: &str) -> Option<Self> {
        match name {
            "membership" => Some(Self::Membership),
            "replication" => Some(Self::Replication),
            "serving" => Some(Self::Serving),
            _ => None,
        }
    }

    fn method(name: &str) -> Option<Self> {
        Self::method_given(name, manager_pub_fns_cached())
    }

    /// A role or roster name counts while the manager exposes its inherent
    /// method to this crate. A module-private one cannot be called from
    /// here (the compiler rejects it), so a call by that name reaches a trait
    /// impl, and the raw manager behind such a trait is counted where it is
    /// named or held. Visibility is read from plurx-core on every run: making
    /// a raw method `pub` again counts its callers again at once.
    fn method_given(name: &str, public: &[String]) -> Option<Self> {
        let exposed = public.iter().any(|method| method == name);
        if ROLE.contains(&name) {
            exposed.then_some(Self::Role)
        } else if ROSTER.contains(&name) {
            exposed.then_some(Self::Roster)
        } else if manager_methods().iter().any(|method| method == name) {
            Some(Self::Manager)
        } else {
            None
        }
    }
}

/// Raw handles and metrics types of the cluster layer.
const TYPES: &[&str] = &[
    "MembershipManager",
    "ClusterAccess",
    "ReplicationMonitor",
    "ServingFence",
    "PassiveRaftMetrics",
    "PassiveMembershipMetrics",
    "LocalDbRaftMetrics",
    "ClockProtocol",
    "RevocationExclusion",
    "ActiveVoterAuthority",
    "ServingProof",
];

/// Cluster mechanisms the facade's standalone backend must never reach: a
/// build without the `cluster` feature has none of them. In `cluster.rs`
/// every spelling of one (a path segment for the lowercase module names, any
/// identifier for a type) sits under `cfg(feature = "cluster")` or
/// `cfg(test)`, or in the `raft(..)` arm of `by_backend!`
/// ([`the_standalone_backend_reaches_no_cluster_mechanism`]).
const BACKEND_ONLY: &[&str] = &[
    "hiqlite",
    "membership",
    "migration",
    "MembershipManager",
    "ClusterAccess",
    "ReplicationMonitor",
    "PassiveRaftMetrics",
    "PassiveMembershipMetrics",
    "LocalDbRaftMetrics",
    "RosterDirectory",
    "RosterSnapshot",
    "ClockProtocol",
    "RevocationExclusion",
    "JobControl",
    "LocalNode",
    "ClockChanges",
    "AppliedStanding",
    "DirectoryReadCounts",
    "SelectedStore",
    "SelectedBackend",
    "AppliedMarkHandle",
    "AppliedWatch",
];

/// The membership manager's local-role answers (build plan §2).
const ROLE: &[&str] = &[
    "is_replicated",
    "local_serving_role",
    "local_maintenance_active",
    "local_node_is_committed_voter",
    "local_node_is_committed_member",
    "local_node_is_active_voter",
    "may_run_cluster_jobs",
];

/// The membership manager's peer rosters (build plan §2).
const ROSTER: &[&str] = &[
    "activity_peers",
    "activity_voter_count",
    "media_peers",
    "media_peers_for_route",
    "operations_peers",
    "reachable_peer_http_urls",
    "node_hostnames",
    "clock_peers",
    "clock_peers_hint",
    "clock_peers_after_authenticated_request",
    "cache_admin_revocation_peers",
];

/// Public `MembershipManager` methods the census does not count, each with
/// why: the name is every other type's too, so a by-name count would count
/// those. Everything else public on the manager is a cluster question.
const NOT_CLUSTER: &[(&str, &str)] = &[
    ("status", "every HTTP response and process has a `status()`"),
    ("finalize", "every digest and hasher has a `finalize()`"),
    (
        "metrics_handle",
        "every subsystem hands out a `metrics_handle()`",
    ),
    (
        "unavailable",
        "a constructor; the type path is counted as `type`",
    ),
    (
        "replicated",
        "a constructor; the type path is counted as `type`",
    ),
];

/// The public methods of `MembershipManager`, from plurx-core's source:
/// every `pub fn` of an inherent `impl MembershipManager` in
/// `cluster/membership.rs` and its production children, less
/// [`NOT_CLUSTER`].
fn manager_methods() -> &'static [String] {
    static METHODS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    METHODS.get_or_init(|| {
        let mut methods = manager_pub_fns()
            .into_iter()
            .filter(|name| !NOT_CLUSTER.iter().any(|(skip, _)| skip == name))
            .collect::<Vec<_>>();
        methods.sort();
        methods.dedup();
        methods
    })
}

fn manager_pub_fns() -> Vec<String> {
    manager_declared_fns(false)
}

fn manager_pub_fns_cached() -> &'static [String] {
    static PUBLIC: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    PUBLIC.get_or_init(manager_pub_fns)
}

fn manager_declared_fns(include_scoped: bool) -> Vec<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plurx-core/src/cluster");
    let mut files = vec![root.join("membership.rs")];
    for entry in std::fs::read_dir(root.join("membership")).expect("membership children") {
        let path = entry.expect("a membership child").path();
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("");
        if path.extension().is_some_and(|ext| ext == "rs")
            && stem != "tests"
            && !stem.ends_with("_tests")
        {
            files.push(path);
        }
    }
    let mut names = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file).expect("read a membership source");
        let syntax = syn::parse_file(&source).expect("a membership source parses");
        for item in syntax.items {
            let syn::Item::Impl(block) = item else {
                continue;
            };
            let syn::Type::Path(ty) = block.self_ty.as_ref() else {
                continue;
            };
            if block.trait_.is_some()
                || is_cfg_test(&block.attrs)
                || !ty
                    .path
                    .segments
                    .last()
                    .is_some_and(|segment| segment.ident == "MembershipManager")
            {
                continue;
            }
            for item in block.items {
                if let syn::ImplItem::Fn(function) = item {
                    let visible = matches!(function.vis, syn::Visibility::Public(_))
                        || (include_scoped
                            && matches!(&function.vis,
                            syn::Visibility::Restricted(scope) if scope.path.is_ident("super")));
                    if visible && !is_cfg_test(&function.attrs) {
                        names.push(function.sig.ident.to_string());
                    }
                }
            }
        }
    }
    names
}

/// Files that own the raw parts, keyed as the census keys them: relative to
/// this crate's `src/`, or `<crate>/<path under src>` for another crate.
const EXEMPT: &[(&str, &str)] = &[
    ("plurxd-cluster/cluster.rs", "the facade itself"),
    (
        "plurxd-cluster/serving_fence.rs",
        "the serving fence is a wrapped mechanism the facade exposes",
    ),
    (
        "http/peer_transport.rs",
        "the signed peer transport `call` (A5/B5) will wrap",
    ),
];

/// Reach-arounds per production file and class, pinned exactly. How the
/// numbers moved, slice by slice, is recorded in
/// `docs/cluster/CLUSTER-FACADE-BUILD.md` §10.
#[rustfmt::skip]
const REACH_AROUNDS: &[(&str, &str, usize)] = &[];

/// The sum of [`REACH_AROUNDS`]; it may only fall.
const CEILING: usize = 0;

fn exempt(rel: &str) -> bool {
    EXEMPT.iter().any(|(path, _)| rel == *path)
}

/// Whether a `cfg` predicate holds only under test: `test`, or an `all(..)`
/// with `test` among its terms. `any(test, ..)` and `not(..)` also compile
/// outside tests, so they are counted.
fn cfg_is_test(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::Path(path) => path.is_ident("test"),
        syn::Meta::List(list) if list.path.is_ident("all") => list
            .parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            )
            .is_ok_and(|terms| terms.iter().any(cfg_is_test)),
        _ => false,
    }
}

fn is_cfg_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attribute| {
        attribute.path().is_ident("cfg")
            && attribute
                .parse_args::<syn::Meta>()
                .is_ok_and(|meta| cfg_is_test(&meta))
    })
}

/// The outer attributes of an expression, for `#[cfg(test)]` on a statement
/// or block.
fn expr_attrs(expr: &syn::Expr) -> &[syn::Attribute] {
    match expr {
        syn::Expr::Array(e) => &e.attrs,
        syn::Expr::Assign(e) => &e.attrs,
        syn::Expr::Async(e) => &e.attrs,
        syn::Expr::Await(e) => &e.attrs,
        syn::Expr::Binary(e) => &e.attrs,
        syn::Expr::Block(e) => &e.attrs,
        syn::Expr::Break(e) => &e.attrs,
        syn::Expr::Call(e) => &e.attrs,
        syn::Expr::Cast(e) => &e.attrs,
        syn::Expr::Closure(e) => &e.attrs,
        syn::Expr::Const(e) => &e.attrs,
        syn::Expr::Continue(e) => &e.attrs,
        syn::Expr::Field(e) => &e.attrs,
        syn::Expr::ForLoop(e) => &e.attrs,
        syn::Expr::Group(e) => &e.attrs,
        syn::Expr::If(e) => &e.attrs,
        syn::Expr::Index(e) => &e.attrs,
        syn::Expr::Infer(e) => &e.attrs,
        syn::Expr::Let(e) => &e.attrs,
        syn::Expr::Lit(e) => &e.attrs,
        syn::Expr::Loop(e) => &e.attrs,
        syn::Expr::Macro(e) => &e.attrs,
        syn::Expr::Match(e) => &e.attrs,
        syn::Expr::MethodCall(e) => &e.attrs,
        syn::Expr::Paren(e) => &e.attrs,
        syn::Expr::Path(e) => &e.attrs,
        syn::Expr::Range(e) => &e.attrs,
        syn::Expr::RawAddr(e) => &e.attrs,
        syn::Expr::Reference(e) => &e.attrs,
        syn::Expr::Repeat(e) => &e.attrs,
        syn::Expr::Return(e) => &e.attrs,
        syn::Expr::Struct(e) => &e.attrs,
        syn::Expr::Try(e) => &e.attrs,
        syn::Expr::TryBlock(e) => &e.attrs,
        syn::Expr::Tuple(e) => &e.attrs,
        syn::Expr::Unary(e) => &e.attrs,
        syn::Expr::Unsafe(e) => &e.attrs,
        syn::Expr::While(e) => &e.attrs,
        syn::Expr::Yield(e) => &e.attrs,
        _ => &[],
    }
}

/// Where a source sits, which decides which of its declarations can reach
/// a counted site.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// A counted production file of this crate: every declaration.
    Daemon,
    /// An exempt facade file: only fields visible outside it. A private
    /// facade field cannot be named from a counted file; the compiler
    /// rejects it.
    Facade,
    /// Another workspace or vendored crate: only its `pub` fields and
    /// aliases, which are all this crate can reach.
    Dependency,
}

/// What the sources declare, read before any site is counted, so a field
/// spelling counts only where a raw handle can actually sit behind it.
///
/// A name counts when no read source declares it (an unknown receiver), or
/// when any declaration of it has a raw or unresolved type: one of
/// [`TYPES`] or an alias of one, a generic parameter, `impl Trait`, `dyn`
/// or `_`. Only a name every declaration gives a proven type is not
/// counted. One raw field anywhere keeps the name counted everywhere.
#[derive(Default)]
struct Declarations {
    declared_fields: BTreeSet<String>,
    raw_fields: BTreeSet<String>,
    /// Local names that stand for a raw type: `use … as`, `type X = …`.
    raw_aliases: BTreeSet<String>,
    /// Names of functions a read source declares returning a raw type.
    raw_returning: BTreeSet<String>,
    /// Raw private fields of the exempt facade: only its own child modules
    /// can name them.
    facade_private_raw_fields: BTreeSet<String>,
    facade_private_declared: BTreeSet<String>,
    pending_facade_private: Vec<(String, syn::Type, BTreeSet<String>)>,
    pending_returns: Vec<(String, syn::Type, BTreeSet<String>)>,
    /// Dependency sources `syn` could not parse; a test requires none.
    unparsed: usize,
    /// `(enum, variant)` of every enum the counted crate declares, so
    /// `Rejection::ServingFence` is not the fence.
    variants: BTreeSet<(String, String)>,
    pending_fields: Vec<(String, syn::Type, BTreeSet<String>)>,
    type_items: Vec<(String, syn::Type)>,
}

impl Declarations {
    fn of(source: &str) -> Self {
        let mut declarations = Self::default();
        declarations.read(source, Scope::Daemon);
        declarations.finish();
        declarations
    }

    fn read(&mut self, source: &str, scope: Scope) {
        self.read_with(source, scope, false);
    }

    /// Read a dependency this crate's manifest does not name. Its type
    /// parameters are not unresolved here: this crate cannot write its types,
    /// so their arguments are the ones chosen by the crates it does name
    /// (OpenRaft's `Membership<NID, N>` reaches plurxd only as Hiqlite's
    /// `Membership<u64, Node>`). A raw type, an alias of one, `impl Trait`,
    /// `dyn` and `_` still count.
    fn read_unnameable(&mut self, source: &str) {
        self.read_with(source, Scope::Dependency, true);
    }

    fn read_with(&mut self, source: &str, scope: Scope, fixed_generics: bool) {
        let Ok(file) = syn::parse_file(source) else {
            assert!(scope == Scope::Dependency, "a production file parses");
            self.unparsed += 1;
            return;
        };
        if is_cfg_test(&file.attrs) {
            return;
        }
        let mut reader = DeclarationReader {
            declarations: self,
            scope,
            generics: Vec::new(),
            fixed_generics,
            trait_impl: false,
            raw_impl: false,
        };
        reader.visit_file(&file);
    }

    /// Resolve aliases of aliases, then classify every pending field.
    fn finish(&mut self) {
        loop {
            let before = self.raw_aliases.len();
            for (name, ty) in &self.type_items {
                if type_names_raw(ty, &BTreeSet::new(), &self.raw_aliases, false) {
                    self.raw_aliases.insert(name.clone());
                }
            }
            if self.raw_aliases.len() == before {
                break;
            }
        }
        for (name, ty, generics) in std::mem::take(&mut self.pending_fields) {
            if type_names_raw(&ty, &generics, &self.raw_aliases, true) {
                self.raw_fields.insert(name);
            }
        }
        for (name, ty, generics) in std::mem::take(&mut self.pending_facade_private) {
            if type_names_raw(&ty, &generics, &self.raw_aliases, true) {
                self.facade_private_raw_fields.insert(name);
            }
        }
        for (name, ty, generics) in std::mem::take(&mut self.pending_returns) {
            if type_names_raw(&ty, &generics, &self.raw_aliases, false) {
                self.raw_returning.insert(name);
            }
        }
    }

    /// Whether a field spelling counts in a file; `inside_facade` is a file
    /// of the facade's own module tree, which can name its private fields.
    fn counts_field(&self, name: &str, inside_facade: bool) -> bool {
        let declared = self.declared_fields.contains(name)
            || (inside_facade && self.facade_private_declared.contains(name));
        !declared
            || self.raw_fields.contains(name)
            || (inside_facade && self.facade_private_raw_fields.contains(name))
    }
}

/// Whether a type names a raw cluster type or an alias of one; with
/// `unresolved`, also whether the census cannot tell what it is.
fn type_names_raw(
    ty: &syn::Type,
    generics: &BTreeSet<String>,
    aliases: &BTreeSet<String>,
    unresolved: bool,
) -> bool {
    struct Probe<'a> {
        generics: &'a BTreeSet<String>,
        aliases: &'a BTreeSet<String>,
        unresolved: bool,
        hit: bool,
    }
    impl<'ast> Visit<'ast> for Probe<'_> {
        fn visit_type_impl_trait(&mut self, ty: &'ast syn::TypeImplTrait) {
            self.hit |= self.unresolved;
            syn::visit::visit_type_impl_trait(self, ty);
        }
        fn visit_type_trait_object(&mut self, ty: &'ast syn::TypeTraitObject) {
            self.hit |= self.unresolved;
            syn::visit::visit_type_trait_object(self, ty);
        }
        fn visit_type_infer(&mut self, ty: &'ast syn::TypeInfer) {
            self.hit |= self.unresolved;
            syn::visit::visit_type_infer(self, ty);
        }
        fn visit_path(&mut self, path: &'ast syn::Path) {
            for segment in &path.segments {
                let name = segment.ident.to_string();
                if TYPES.contains(&name.as_str()) || self.aliases.contains(&name) {
                    self.hit = true;
                }
            }
            if self.unresolved && self.generics.contains(&path.segments[0].ident.to_string()) {
                self.hit = true;
            }
            syn::visit::visit_path(self, path);
        }
    }
    let mut probe = Probe {
        generics,
        aliases,
        unresolved,
        hit: false,
    };
    probe.visit_type(ty);
    probe.hit
}

struct DeclarationReader<'d> {
    declarations: &'d mut Declarations,
    scope: Scope,
    generics: Vec<BTreeSet<String>>,
    /// A crate this one cannot name: its type parameters are fixed by the
    /// crates that expose its types, so they are not recorded as unresolved.
    fixed_generics: bool,
    /// Inside `impl Trait for X`, whose functions are as visible as the trait.
    trait_impl: bool,
    /// Inside an `impl` of a raw type: its methods need a raw receiver, which
    /// a counted file can only get through a site the census already counts.
    raw_impl: bool,
}

impl DeclarationReader<'_> {
    fn with_generics(&mut self, generics: &syn::Generics, visit: impl FnOnce(&mut Self)) {
        let mut names = self.generics.last().cloned().unwrap_or_default();
        for param in generics.type_params().filter(|_| !self.fixed_generics) {
            names.insert(param.ident.to_string());
        }
        self.generics.push(names);
        visit(self);
        self.generics.pop();
    }

    fn public(vis: &syn::Visibility) -> bool {
        matches!(vis, syn::Visibility::Public(_))
    }

    /// Record a function whose return type may name a raw type, if a
    /// counted file can call it.
    fn returns(&mut self, vis: &syn::Visibility, attrs: &[syn::Attribute], sig: &syn::Signature) {
        if is_cfg_test(attrs) || self.raw_impl {
            return;
        }
        let visible = match self.scope {
            Scope::Daemon => true,
            Scope::Facade => !matches!(vis, syn::Visibility::Inherited),
            Scope::Dependency => Self::public(vis),
        };
        if let (true, syn::ReturnType::Type(_, ty)) = (visible, &sig.output) {
            let mut generics = self.generics.last().cloned().unwrap_or_default();
            for param in sig.generics.type_params().filter(|_| !self.fixed_generics) {
                generics.insert(param.ident.to_string());
            }
            self.declarations.pending_returns.push((
                sig.ident.to_string(),
                (**ty).clone(),
                generics,
            ));
        }
    }
}

impl<'ast> Visit<'ast> for DeclarationReader<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        let skip = match item {
            syn::Item::Mod(item) => is_cfg_test(&item.attrs),
            syn::Item::Struct(item) => is_cfg_test(&item.attrs),
            syn::Item::Enum(item) => is_cfg_test(&item.attrs),
            syn::Item::Union(item) => is_cfg_test(&item.attrs),
            syn::Item::Impl(item) => is_cfg_test(&item.attrs),
            syn::Item::Fn(item) => is_cfg_test(&item.attrs),
            syn::Item::Type(item) => is_cfg_test(&item.attrs),
            syn::Item::Use(item) => is_cfg_test(&item.attrs),
            _ => false,
        };
        if !skip {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        self.with_generics(&item.generics, |reader| {
            syn::visit::visit_item_struct(reader, item);
        });
    }

    fn visit_item_union(&mut self, item: &'ast syn::ItemUnion) {
        self.with_generics(&item.generics, |reader| {
            syn::visit::visit_item_union(reader, item);
        });
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        if self.scope != Scope::Dependency {
            for variant in &item.variants {
                self.declarations
                    .variants
                    .insert((item.ident.to_string(), variant.ident.to_string()));
            }
        }
        self.with_generics(&item.generics, |reader| {
            syn::visit::visit_item_enum(reader, item);
        });
    }

    fn visit_field(&mut self, field: &'ast syn::Field) {
        if is_cfg_test(&field.attrs) {
            return;
        }
        let Some(name) = field.ident.as_ref().map(ToString::to_string) else {
            return;
        };
        let visible = match self.scope {
            Scope::Daemon => true,
            Scope::Facade => !matches!(field.vis, syn::Visibility::Inherited),
            Scope::Dependency => Self::public(&field.vis),
        };
        if !visible && self.scope == Scope::Facade && Class::field(&name).is_some() {
            self.declarations
                .facade_private_declared
                .insert(name.clone());
            let generics = self.generics.last().cloned().unwrap_or_default();
            self.declarations
                .pending_facade_private
                .push((name, field.ty.clone(), generics));
            return;
        }
        if visible && Class::field(&name).is_some() {
            self.declarations.declared_fields.insert(name.clone());
            let generics = self.generics.last().cloned().unwrap_or_default();
            self.declarations
                .pending_fields
                .push((name, field.ty.clone(), generics));
        }
    }

    fn visit_item_type(&mut self, item: &'ast syn::ItemType) {
        if self.scope != Scope::Dependency || Self::public(&item.vis) {
            self.declarations
                .type_items
                .push((item.ident.to_string(), (*item.ty).clone()));
        }
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let (outer_trait, outer_raw) = (self.trait_impl, self.raw_impl);
        self.trait_impl = item.trait_.is_some();
        self.raw_impl = matches!(item.self_ty.as_ref(), syn::Type::Path(path)
            if path.path.segments.last().is_some_and(|segment|
                TYPES.contains(&segment.ident.to_string().as_str())));
        self.with_generics(&item.generics, |reader| {
            syn::visit::visit_item_impl(reader, item);
        });
        self.trait_impl = outer_trait;
        self.raw_impl = outer_raw;
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.returns(&item.vis, &item.attrs, &item.sig);
        syn::visit::visit_item_fn(self, item);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        let vis = if self.trait_impl {
            syn::Visibility::Public(Default::default())
        } else {
            item.vis.clone()
        };
        self.returns(&vis, &item.attrs, &item.sig);
        syn::visit::visit_impl_item_fn(self, item);
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        let public = self.scope != Scope::Dependency || Self::public(&item.vis);
        if public {
            for entry in &item.items {
                if let syn::TraitItem::Fn(function) = entry {
                    self.returns(
                        &syn::Visibility::Public(Default::default()),
                        &function.attrs,
                        &function.sig,
                    );
                }
            }
        }
        syn::visit::visit_item_trait(self, item);
    }

    fn visit_use_rename(&mut self, rename: &'ast syn::UseRename) {
        if TYPES.contains(&rename.ident.to_string().as_str()) {
            self.declarations
                .raw_aliases
                .insert(rename.rename.to_string());
        }
    }
}

struct Counter<'d> {
    counts: BTreeMap<Class, usize>,
    declarations: &'d Declarations,
    /// A file of the facade's own module tree (`cluster/…`).
    inside_facade: bool,
    /// The self type of each enclosing `impl`, innermost last.
    impls: Vec<String>,
}

impl Counter<'_> {
    /// A field spelling counts only where a raw handle can sit behind it.
    fn field(&self, name: &str) -> Option<Class> {
        Class::field(name).filter(|_| self.declarations.counts_field(name, self.inside_facade))
    }

    fn add(&mut self, class: Class) {
        *self.counts.entry(class).or_default() += 1;
    }

    /// The class of a path given as its segment names, if it counts. A raw
    /// type's name, or an alias of one, is the raw type unless it follows
    /// `Self` or an enum this crate declares with a variant of that name.
    fn path_class<'a>(&self, segments: impl Iterator<Item = &'a str>) -> Option<Class> {
        let segments = segments.collect::<Vec<_>>();
        let first = *segments.first()?;
        let mut class = (first == "hiqlite").then_some(Class::Hiqlite);
        for (at, segment) in segments.iter().enumerate() {
            let raw = TYPES.contains(segment) || self.declarations.raw_aliases.contains(*segment);
            let owner = match segments.get(at.wrapping_sub(1)) {
                Some(&"Self") => self.impls.last().map(String::as_str),
                Some(owner) if at > 0 => Some(*owner),
                _ => None,
            };
            let variant = owner.is_some_and(|owner| {
                self.declarations
                    .variants
                    .contains(&(owner.to_owned(), (*segment).to_owned()))
            });
            if raw && !variant {
                class = Some(Class::Type);
            }
        }
        class
    }

    fn scan_use(&mut self, tree: &syn::UseTree, prefix: &mut Vec<String>) {
        match tree {
            syn::UseTree::Path(path) => {
                prefix.push(path.ident.to_string());
                self.scan_use(&path.tree, prefix);
                prefix.pop();
            }
            syn::UseTree::Name(name) => self.use_leaf(prefix, Some(name.ident.to_string())),
            syn::UseTree::Rename(rename) => {
                self.use_leaf(prefix, Some(rename.ident.to_string()));
            }
            syn::UseTree::Glob(_) => self.use_leaf(prefix, None),
            syn::UseTree::Group(group) => {
                for tree in &group.items {
                    self.scan_use(tree, prefix);
                }
            }
        }
    }

    fn use_leaf(&mut self, prefix: &[String], leaf: Option<String>) {
        let segments = prefix.iter().map(String::as_str).chain(leaf.as_deref());
        if let Some(class) = self.path_class(segments) {
            self.add(class);
        }
    }

    /// Macro bodies are tokens, not syntax: scan them for the same spellings.
    fn scan_tokens(&mut self, tokens: TokenStream) {
        let tokens = tokens.into_iter().collect::<Vec<_>>();
        let mut at = 0;
        while at < tokens.len() {
            match &tokens[at] {
                TokenTree::Group(group) => self.scan_tokens(group.stream()),
                TokenTree::Punct(punct) if punct.as_char() == '.' => {
                    // `..serving` is a range or a struct update, not a field.
                    let rest = at > 0
                        && matches!(&tokens[at - 1], TokenTree::Punct(prior) if prior.as_char() == '.');
                    if let (false, Some(TokenTree::Ident(name))) = (rest, tokens.get(at + 1)) {
                        let name = name.to_string();
                        let called = matches!(
                            tokens.get(at + 2),
                            Some(TokenTree::Group(group))
                                if group.delimiter() == Delimiter::Parenthesis
                        ) || matches!(
                            tokens.get(at + 2),
                            Some(TokenTree::Punct(punct)) if punct.as_char() == ':'
                        );
                        if called {
                            if let Some(class) = Class::method(&name) {
                                self.add(class);
                            }
                            if self.declarations.raw_returning.contains(&name) {
                                self.add(Class::Accessor);
                            }
                        } else if let Some(class) = self.field(&name) {
                            self.add(class);
                        }
                        at += 2;
                        continue;
                    }
                }
                TokenTree::Ident(first) => {
                    // A path: `a::b::c`. Collect its segments and classify it
                    // once, as `syn` would for the same path outside a macro.
                    let mut segments = vec![first.to_string()];
                    let mut next = at + 1;
                    while let (Some(TokenTree::Punct(a)), Some(TokenTree::Punct(b))) =
                        (tokens.get(next), tokens.get(next + 1))
                    {
                        if a.as_char() != ':' || b.as_char() != ':' {
                            break;
                        }
                        let Some(TokenTree::Ident(segment)) = tokens.get(next + 2) else {
                            break;
                        };
                        segments.push(segment.to_string());
                        next += 3;
                    }
                    if segments.len() >= 2
                        && segments[segments.len() - 2] == "PeerTransport"
                        && segments[segments.len() - 1] == "new"
                    {
                        self.add(Class::Transport);
                    }
                    if let Some(class) = self.path_class(segments.iter().map(String::as_str)) {
                        self.add(class);
                    }
                    at = next;
                    continue;
                }
                _ => {}
            }
            at += 1;
        }
    }
}

impl<'ast> Visit<'ast> for Counter<'_> {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        let attrs = match item {
            syn::Item::Const(item) => &item.attrs,
            syn::Item::Enum(item) => &item.attrs,
            syn::Item::ExternCrate(item) => &item.attrs,
            syn::Item::Fn(item) => &item.attrs,
            syn::Item::ForeignMod(item) => &item.attrs,
            syn::Item::Impl(item) => &item.attrs,
            syn::Item::Macro(item) => &item.attrs,
            syn::Item::Mod(item) => &item.attrs,
            syn::Item::Static(item) => &item.attrs,
            syn::Item::Struct(item) => &item.attrs,
            syn::Item::Trait(item) => &item.attrs,
            syn::Item::TraitAlias(item) => &item.attrs,
            syn::Item::Type(item) => &item.attrs,
            syn::Item::Union(item) => &item.attrs,
            syn::Item::Use(item) => &item.attrs,
            _ => return syn::visit::visit_item(self, item),
        };
        if !is_cfg_test(attrs) {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
        let attrs = match item {
            syn::ImplItem::Const(item) => &item.attrs,
            syn::ImplItem::Fn(item) => &item.attrs,
            syn::ImplItem::Type(item) => &item.attrs,
            syn::ImplItem::Macro(item) => &item.attrs,
            _ => return syn::visit::visit_impl_item(self, item),
        };
        if !is_cfg_test(attrs) {
            syn::visit::visit_impl_item(self, item);
        }
    }

    fn visit_trait_item(&mut self, item: &'ast syn::TraitItem) {
        let attrs = match item {
            syn::TraitItem::Const(item) => &item.attrs,
            syn::TraitItem::Fn(item) => &item.attrs,
            syn::TraitItem::Type(item) => &item.attrs,
            syn::TraitItem::Macro(item) => &item.attrs,
            _ => return syn::visit::visit_trait_item(self, item),
        };
        if !is_cfg_test(attrs) {
            syn::visit::visit_trait_item(self, item);
        }
    }

    fn visit_field(&mut self, field: &'ast syn::Field) {
        if !is_cfg_test(&field.attrs) {
            syn::visit::visit_field(self, field);
        }
    }

    fn visit_field_value(&mut self, field: &'ast syn::FieldValue) {
        if is_cfg_test(&field.attrs) {
            return;
        }
        // `Foo { membership }`: the shorthand moves the handle by name.
        if let (None, syn::Member::Named(name)) = (&field.colon_token, &field.member) {
            if let Some(class) = self.field(&name.to_string()) {
                self.add(class);
            }
        }
        syn::visit::visit_field_value(self, field);
    }

    /// `let AppState { membership, .. } = state;` takes the handle out by
    /// name, and whatever is then called on it would count nothing.
    fn visit_field_pat(&mut self, field: &'ast syn::FieldPat) {
        if is_cfg_test(&field.attrs) {
            return;
        }
        if let syn::Member::Named(name) = &field.member {
            if let Some(class) = self.field(&name.to_string()) {
                self.add(class);
            }
        }
        syn::visit::visit_field_pat(self, field);
    }

    fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
        let skip = match stmt {
            syn::Stmt::Expr(expr, _) => is_cfg_test(expr_attrs(expr)),
            syn::Stmt::Macro(mac) => is_cfg_test(&mac.attrs),
            _ => false,
        };
        if !skip {
            syn::visit::visit_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if !is_cfg_test(expr_attrs(expr)) {
            syn::visit::visit_expr(self, expr);
        }
    }

    fn visit_local(&mut self, local: &'ast syn::Local) {
        if !is_cfg_test(&local.attrs) {
            syn::visit::visit_local(self, local);
        }
    }

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        if !is_cfg_test(&arm.attrs) {
            syn::visit::visit_arm(self, arm);
        }
    }

    fn visit_expr_field(&mut self, field: &'ast syn::ExprField) {
        if let syn::Member::Named(name) = &field.member {
            if let Some(class) = self.field(&name.to_string()) {
                self.add(class);
            }
        }
        syn::visit::visit_expr_field(self, field);
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        let name = match item.self_ty.as_ref() {
            syn::Type::Path(path) => path
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string())
                .unwrap_or_default(),
            _ => String::new(),
        };
        self.impls.push(name);
        syn::visit::visit_item_impl(self, item);
        self.impls.pop();
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        let name = call.method.to_string();
        if let Some(class) = Class::method(&name) {
            self.add(class);
        }
        if self.declarations.raw_returning.contains(&name) {
            self.add(Class::Accessor);
        }
        syn::visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = call.func.as_ref() {
            let segments = &path.path.segments;
            if segments.last().is_some_and(|last| {
                self.declarations
                    .raw_returning
                    .contains(&last.ident.to_string())
            }) {
                self.add(Class::Accessor);
            }
            if segments.len() >= 2
                && segments[segments.len() - 2].ident == "PeerTransport"
                && segments[segments.len() - 1].ident == "new"
            {
                self.add(Class::Transport);
            }
        }
        syn::visit::visit_expr_call(self, call);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        let names = path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect::<Vec<_>>();
        if let Some(class) = self.path_class(names.iter().map(String::as_str)) {
            self.add(class);
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.scan_use(&item.tree, &mut Vec::new());
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.visit_path(&mac.path);
        self.scan_tokens(mac.tokens.clone());
    }
}

/// Count one self-contained source: its own declarations decide its
/// field spellings.
fn census_of(source: &str) -> BTreeMap<Class, usize> {
    census_with(source, &Declarations::of(source), false)
}

fn census_with(
    source: &str,
    declarations: &Declarations,
    inside_facade: bool,
) -> BTreeMap<Class, usize> {
    let file = syn::parse_file(source).expect("a production file parses");
    // A test mounted from another crate can carry its own inner cfg.
    // Require the same unambiguous test-only condition as for an item.
    if is_cfg_test(&file.attrs) {
        return BTreeMap::new();
    }
    let mut counter = Counter {
        counts: BTreeMap::new(),
        declarations,
        inside_facade,
        impls: Vec::new(),
    };
    counter.visit_file(&file);
    counter.counts
}

/// Daemon crates the census does not count, each with its reason. The census
/// counts every other `plurxd*` workspace crate, as it counted the whole
/// daemon before the crate split; a newly extracted crate is counted without
/// editing anything. `tests/operations/test_cluster_facade_ratchet.py` fails
/// a change that adds a crate here.
const UNCOUNTED: &[(&str, &str)] = &[];

/// Every `plurxd*` workspace crate other than this one that the census
/// counts, sorted. Their files are keyed `<crate>/<path under src>`.
fn census_siblings() -> Vec<String> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace crates directory");
    let mut siblings: Vec<String> = daemon_crates(crates)
        .into_iter()
        .filter(|name| name != env!("CARGO_PKG_NAME"))
        .filter(|name| !UNCOUNTED.iter().any(|(uncounted, _)| uncounted == name))
        .collect();
    siblings.sort();
    siblings
}

/// Every `plurxd*` workspace crate directory with a `src/`.
fn daemon_crates(crates: &Path) -> Vec<String> {
    std::fs::read_dir(crates)
        .expect("read the workspace crates directory")
        .map(|entry| entry.expect("a workspace crate entry").path())
        .filter(|path| path.join("src").is_dir())
        .filter_map(|path| Some(path.file_name()?.to_str()?.to_owned()))
        .filter(|name| name.starts_with("plurxd"))
        .collect()
}

/// A dependency is nameable if any audited crate names it in [dependencies]
/// or [target.*.dependencies]. Dev-only dependencies do not count.
fn nameable_packages() -> BTreeSet<String> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut names = production_dependencies(here);
    for sibling in census_siblings() {
        names.extend(production_dependencies(&here.join("..").join(sibling)));
    }
    names
}

fn production_dependencies(directory: &Path) -> BTreeSet<String> {
    let manifest = directory.join("Cargo.toml");
    let manifest: toml::Table = std::fs::read_to_string(&manifest)
        .expect("read this crate's manifest")
        .parse()
        .expect("this crate's manifest parses");
    let mut tables = vec![manifest.get("dependencies")];
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        tables.extend(targets.values().map(|target| target.get("dependencies")));
    }
    let mut names = BTreeSet::new();
    for table in tables
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_table)
    {
        for (key, value) in table {
            let package = value
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(key);
            names.insert(package.to_owned());
        }
    }
    names
}

/// The `[package] name` of the crate whose `src/` is `src`.
fn package_name(src: &Path) -> String {
    let manifest = src.parent().expect("a crate directory").join("Cargo.toml");
    let manifest: toml::Table = std::fs::read_to_string(&manifest)
        .expect("read a dependency manifest")
        .parse()
        .expect("a dependency manifest parses");
    manifest["package"]["name"]
        .as_str()
        .expect("a package name")
        .to_owned()
}

/// Production sources of every other workspace and vendored crate, whose
/// `pub` fields the audited crates can reach, each with whether any of them
/// names its package (see [`Declarations::read_unnameable`]).
fn dependency_sources() -> Vec<(String, bool)> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"))
        .canonicalize()
        .expect("the crate directory");
    let crates = manifest.parent().expect("workspace crates directory");
    let nameable = nameable_packages();
    let mut roots = Vec::new();
    for parent in [crates.to_owned(), manifest.join("../../vendor")] {
        for entry in std::fs::read_dir(&parent).expect("a workspace crate directory") {
            let path = entry.expect("a workspace crate").path().join("src");
            let Ok(path) = path.canonicalize() else {
                continue;
            };
            if path.is_dir() && !path.starts_with(&manifest) {
                let package = package_name(&path);
                // The startup and CLI sources are counted by census() itself.
                if package == "plurxd" {
                    continue;
                }
                let named = nameable.contains(&package);
                roots.push((path, named));
            }
        }
    }
    let mut sources = Vec::new();
    while let Some((directory, named)) = roots.pop() {
        for entry in std::fs::read_dir(&directory).expect("a source directory") {
            let path = entry.expect("a source entry").path();
            let stem = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("");
            if path.is_dir() {
                if stem != "tests" {
                    roots.push((path, named));
                }
            } else if path.extension().is_some_and(|ext| ext == "rs")
                && stem != "tests"
                && !stem.ends_with("_tests")
            {
                let source = std::fs::read_to_string(&path).expect("read a dependency source");
                sources.push((source, named));
            }
        }
    }
    sources
}

fn read_dependencies(declarations: &mut Declarations) {
    for (source, named) in dependency_sources() {
        if named {
            declarations.read(&source, Scope::Dependency);
        } else {
            declarations.read_unnameable(&source);
        }
    }
}

type Census = BTreeMap<(String, Class), usize>;

fn src_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// The file a census key names: `<crate>/<path>` for a counted sibling,
/// else a path under this crate's `src/`.
fn census_path(key: &str) -> std::path::PathBuf {
    if let Some((owner, rest)) = key.split_once('/') {
        if census_siblings().iter().any(|sibling| sibling == owner) {
            return Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join(owner)
                .join("src")
                .join(rest);
        }
    }
    src_root().join(key)
}

/// Every production file's reach-arounds.
fn census() -> Census {
    // A sibling's file claims an exemption only by its crate-qualified key.
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace crates directory");
    let siblings = census_siblings().into_iter().map(|name| {
        let root = crates
            .join(&name)
            .join("src")
            .canonicalize()
            .expect("sibling source directory");
        (format!("{name}/"), root)
    });
    let mut files = Vec::new();
    for (prefix, root) in std::iter::once((String::new(), src_root())).chain(siblings) {
        for path in source_inventory::production_files(&root, &[]) {
            let rel = path
                .strip_prefix(&root)
                .expect("a production file under src")
                .to_string_lossy()
                .replace('\\', "/");
            let source = std::fs::read_to_string(&path).expect("read a production file");
            files.push((format!("{prefix}{rel}"), source));
        }
    }
    let mut declarations = Declarations::default();
    for (rel, source) in &files {
        let scope = if exempt(rel) {
            Scope::Facade
        } else {
            Scope::Daemon
        };
        declarations.read(source, scope);
    }
    read_dependencies(&mut declarations);
    declarations.finish();
    let mut census = Census::new();
    for (rel, source) in &files {
        if exempt(rel) {
            continue;
        }
        let inside_facade = rel.starts_with("cluster/");
        for (class, count) in census_with(source, &declarations, inside_facade) {
            census.insert((rel.clone(), class), count);
        }
    }
    census
}

fn pinned() -> Census {
    REACH_AROUNDS
        .iter()
        .map(|(file, label, count)| {
            let class = Class::ALL
                .into_iter()
                .find(|class| class.label() == *label)
                .unwrap_or_else(|| panic!("{file}: unknown class {label}"));
            (((*file).to_owned(), class), *count)
        })
        .collect()
}

/// Every (file, class) whose count differs from its pin, by name.
fn differences(observed: &Census, pinned: &Census) -> Vec<String> {
    let mut keys = observed.keys().chain(pinned.keys()).collect::<Vec<_>>();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter_map(|key| {
            let found = observed.get(key).copied().unwrap_or(0);
            let pin = pinned.get(key).copied().unwrap_or(0);
            (found != pin)
                .then(|| format!("{} [{}]: found {found}, pinned {pin}", key.0, key.1.label()))
        })
        .collect()
}

/// The table as it would have to read, for a change that moves a count.
fn table(census: &Census) -> String {
    census
        .iter()
        .filter(|(_, count)| **count > 0)
        .map(|((file, class), count)| {
            format!("    (\"{file}\", \"{}\", {count}),\n", class.label())
        })
        .collect()
}

#[test]
fn reach_arounds_match_the_pinned_census() {
    let observed = census();
    let differences = differences(&observed, &pinned());
    assert!(
        differences.is_empty(),
        "cluster reach-arounds moved. Ask `state.cluster` instead of the raw \
         part; a file that lost a site lowers its pin and CEILING in the same \
         change.\n{}\nThe table now reads:\n{}total {}",
        differences.join("\n"),
        table(&observed),
        observed.values().sum::<usize>(),
    );
}

#[test]
fn the_ceiling_is_the_table_sum_with_no_headroom() {
    let sum = REACH_AROUNDS
        .iter()
        .map(|(_, _, count)| count)
        .sum::<usize>();
    assert_eq!(CEILING, sum, "CEILING must equal the sum of REACH_AROUNDS");
    for (file, _, count) in REACH_AROUNDS {
        assert!(*count > 0, "{file}: a zero pin is an entry to delete");
    }
}

#[test]
fn every_exemption_names_a_real_path_and_a_reason() {
    for (path, reason) in EXEMPT {
        assert!(!reason.is_empty(), "{path}: an exemption states its reason");
        assert!(
            census_path(path).is_file(),
            "{path}: an exemption names a path that exists"
        );
    }
    for (file, _, _) in REACH_AROUNDS {
        assert!(!exempt(file), "{file}: an exempt file has no pin");
    }
}

/// The census counts every daemon crate except those [`UNCOUNTED`] names,
/// so splitting the daemon further cannot narrow it.
#[test]
fn the_census_counts_every_daemon_crate_but_the_uncounted() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace crates directory");
    let discovered = daemon_crates(crates);
    for (name, reason) in UNCOUNTED {
        assert!(
            !reason.is_empty(),
            "{name}: an uncounted crate states its reason"
        );
        assert!(
            discovered.iter().any(|found| found == name),
            "{name}: an uncounted crate exists"
        );
    }
    // The expectation comes from the workspace manifest, not from
    // `daemon_crates`, so a filter added to the discovery fails here.
    let mut expected: Vec<String> = workspace_daemon_members()
        .into_iter()
        .filter(|name| name != env!("CARGO_PKG_NAME"))
        .filter(|name| !UNCOUNTED.iter().any(|(uncounted, _)| uncounted == name))
        .collect();
    expected.sort();
    let counted = census_siblings();
    assert_eq!(counted, expected);
    for owner in [
        "plurxd",
        "plurxd-admission",
        "plurxd-app",
        "plurxd-base",
        "plurxd-catalog-http",
        "plurxd-cluster",
        "plurxd-media",
        "plurxd-media-core",
        "plurxd-playback",
        "plurxd-telemetry",
        "plurxd-version",
    ] {
        assert!(
            counted.iter().any(|name| name == owner),
            "{owner} is counted"
        );
    }
}

/// The `plurxd*` crates the workspace manifest lists as members, read
/// independently of the on-disk discovery so a narrowed discovery fails.
fn workspace_daemon_members() -> Vec<String> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let manifest: toml::Table = std::fs::read_to_string(&manifest)
        .expect("read the workspace manifest")
        .parse()
        .expect("the workspace manifest parses");
    let mut members: Vec<String> = manifest["workspace"]["members"]
        .as_array()
        .expect("workspace members")
        .iter()
        .filter_map(|member| member.as_str()?.strip_prefix("crates/"))
        .filter(|name| name.starts_with("plurxd"))
        .map(str::to_owned)
        .collect();
    members.sort();
    members
}

/// Synthetic controls: each spelling a new reach-around could take is
/// counted, and added to a real file it fails the census naming that file
/// and class.
#[test]
fn a_new_reach_around_fails_naming_its_file_and_class() {
    let cases: &[(&str, &str, &[Class])] = &[
        (
            "direct",
            "async fn f(state: &AppState) { let _ = state.membership.promote_learner(id).await; }",
            &[Class::Membership, Class::Manager],
        ),
        (
            "split across lines",
            "async fn f(state: &AppState) {\n    let _ = state\n        .membership\n        \
             .promote_learner(id)\n        .await;\n}",
            &[Class::Membership, Class::Manager],
        ),
        (
            "a cloned field",
            "impl Pool { async fn f(&self) { let _ = self.membership.promote_learner(id).await; } }",
            &[Class::Membership, Class::Manager],
        ),
        (
            "a transport",
            "fn f(m: Manager) -> crate::http::peer_transport::PeerTransport { PeerTransport::new(m) }",
            &[Class::Transport],
        ),
        (
            "inside a macro",
            "async fn f(&self) { let _ = tokio::join!(self.membership.promote_learner(id), \
             self.serving.is_ready()); }",
            &[Class::Membership, Class::Manager, Class::Serving],
        ),
        (
            "a raw type",
            "fn f(m: plurx_core::cluster::membership::MembershipManager) {}",
            &[Class::Type],
        ),
        ("a hiqlite path", "fn f() -> hiqlite::Error { todo!() }", &[Class::Hiqlite]),
        (
            "a destructured handle",
            "async fn f(state: &AppState) { let AppState { membership, .. } = state; \
             let _ = membership.issue_token(d).await; }",
            &[Class::Membership, Class::Manager],
        ),
        (
            "a shorthand field",
            "fn f(serving: Fence) -> S { S { serving } }",
            &[Class::Serving],
        ),
        (
            "a manager method on a renamed field",
            "async fn f(&self) { let _ = self.cluster_handle.promote_learner(id).await; }",
            &[Class::Manager],
        ),
        (
            "a test-and-something cfg is still production when any",
            "#[cfg(any(test, unix))] fn f(s: &S) { let _ = s.replication; }",
            &[Class::Replication],
        ),
    ];
    let real = pinned();
    for (name, source, classes) in cases {
        let counted = census_of(source);
        for class in *classes {
            assert!(
                counted.get(class).copied().unwrap_or(0) > 0,
                "{name}: {} is not counted in {source}",
                class.label()
            );
        }
        let mut observed = real.clone();
        for (class, count) in counted {
            *observed
                .entry(("watched.rs".to_owned(), class))
                .or_default() += count;
        }
        let differences = differences(&observed, &real);
        for class in *classes {
            assert!(
                differences
                    .iter()
                    .any(|line| line.starts_with(&format!("watched.rs [{}]", class.label()))),
                "{name}: the census does not fail naming watched.rs [{}]: {differences:?}",
                class.label()
            );
        }
    }
}

#[test]
fn test_only_items_are_not_counted() {
    let body = "fn f(s: &S) { let _ = s.membership; }";
    assert!(census_of(&format!("#![cfg(test)] {body}")).is_empty());
    assert_eq!(
        census_of(&format!(
            r#"#![cfg(any(test, feature = "test-support"))] {body}"#
        ))
        .get(&Class::Membership),
        Some(&1)
    );
    let source =
        "#[cfg(test)] mod tests { fn f(s: &S) { let _ = s.membership.activity_peers(); } }\n\
                  impl S { #[cfg(test)] fn g(&self) { let _ = self.serving.is_ready(); } }\n\
                  fn h(s: &S) { let _ = s.replication; }";
    let counted = census_of(source);
    assert_eq!(counted.get(&Class::Replication), Some(&1));
    assert_eq!(counted.get(&Class::Membership), None);
    assert_eq!(counted.get(&Class::Serving), None);
    assert_eq!(counted.get(&Class::Roster), None);
}

#[test]
fn test_only_conjunctions_statements_and_blocks_are_not_counted() {
    let source = "#[cfg(all(test, unix))] fn f(s: &S) { let _ = s.membership; }\n\
                  fn g(s: &S) {\n\
                      #[cfg(test)]\n\
                      s.serving.reset();\n\
                      #[cfg(test)]\n\
                      { let _ = s.membership.media_peers(); }\n\
                      #[cfg(test)]\n\
                      tracing::debug!(\"{:?}\", s.replication);\n\
                  }";
    assert_eq!(census_of(source), BTreeMap::new());
}

#[test]
fn a_struct_update_in_a_macro_is_not_a_field() {
    let counted = census_of("fn f() -> Vec<S> { vec![S { a: 1, ..serving }] }");
    assert_eq!(counted.get(&Class::Serving), None);
    let counted = census_of("fn f() -> Vec<S> { vec![s.serving] }");
    assert_eq!(counted.get(&Class::Serving), Some(&1));
}

/// Classification by declaration: what the census must still count, and the
/// one shape it no longer counts, a field every declaration proves local.
#[test]
fn spellings_count_by_what_the_crate_declares() {
    let counted: &[(&str, &str, Class)] = &[
        (
            "a raw handle under another field name",
            "struct S { handle: MembershipManager }\n\
             async fn f(s: &S) { let _ = s.handle.promote_learner(1).await; }",
            Class::Type,
        ),
        (
            "a use-as alias of a raw type",
            "use plurx_core::cluster::membership::MembershipManager as Mm;\n\
             fn f(m: Mm) -> Mm { m }",
            Class::Type,
        ),
        (
            "a type alias of a raw type",
            "type Mm = plurx_core::cluster::membership::MembershipManager;\n\
             fn f(m: Mm) {}",
            Class::Type,
        ),
        (
            "an accessor returning a raw type",
            "impl S { fn raw(&self) -> &ServingFence { &self.x } }",
            Class::Type,
        ),
        (
            "a generic-typed field",
            "struct S<T> { membership: T }\n\
             fn f<T>(s: &S<T>) { let _ = &s.membership; }",
            Class::Membership,
        ),
        (
            "a trait-object field",
            "struct S { serving: Box<dyn Gate> }\n\
             fn f(s: &S) { let _ = &s.serving; }",
            Class::Serving,
        ),
        (
            "a raw clone through a local binding",
            "struct S { membership: MembershipManager }\n\
             fn f(s: &S) { let m = s.membership.clone(); drop(m); }",
            Class::Membership,
        ),
        (
            "a proven field sharing its name with a raw one",
            "struct Row { membership: Status }\n\
             struct State { membership: MembershipManager }\n\
             fn f(r: &Row) -> &str { &r.membership.node_id }",
            Class::Membership,
        ),
        (
            "an undeclared receiver",
            "fn f(s: &Other) -> bool { s.serving.is_ready() }",
            Class::Serving,
        ),
        (
            "the raw type beside a same-named variant",
            "enum E { ServingFence }\n\
             fn f(fence: ServingFence) -> E { E::ServingFence }",
            Class::Type,
        ),
    ];
    for (name, source, class) in counted {
        let found = census_of(source).get(class).copied().unwrap_or(0);
        assert!(
            found > 0,
            "{name}: {} is not counted in {source}",
            class.label()
        );
    }
    let alias = census_of(
        "use plurx_core::cluster::membership::MembershipManager as Mm;\n\
         fn f(m: Mm) -> Mm { m }",
    );
    assert_eq!(
        alias.get(&Class::Type),
        Some(&3),
        "the import and both uses"
    );

    let local = census_of(
        "struct Row { membership: Status, serving: Readiness }\n\
         enum Rejection { ServingFence }\n\
         impl Rejection { fn code(&self) -> u16 { match self { Self::ServingFence => 503 } } }\n\
         fn f(r: &Row) -> bool { r.serving.ready && !r.membership.node_id.is_empty() }\n\
         fn g() -> Rejection { Rejection::ServingFence }",
    );
    assert_eq!(
        local,
        BTreeMap::new(),
        "proven local fields and variants are not raw"
    );
}

/// A file the census has never seen fails naming that file.
#[test]
fn a_new_file_fails_naming_itself() {
    let real = pinned();
    let mut observed = real.clone();
    observed.insert(("brand_new.rs".to_owned(), Class::Membership), 1);
    assert!(differences(&observed, &real)
        .iter()
        .any(|line| line.starts_with("brand_new.rs [membership]")));
}

/// Role and roster detection follows the manager's real visibility: a name
/// the manager exposes counts, and the same name counts no longer once
/// plurx-core makes its inherent method module-private.
#[test]
fn role_and_roster_names_count_while_the_manager_exposes_them() {
    let exposed = vec![
        "may_run_cluster_jobs".to_owned(),
        "operations_peers".to_owned(),
    ];
    assert_eq!(
        Class::method_given("may_run_cluster_jobs", &exposed),
        Some(Class::Role)
    );
    assert_eq!(
        Class::method_given("operations_peers", &exposed),
        Some(Class::Roster)
    );
    assert_eq!(Class::method_given("may_run_cluster_jobs", &[]), None);
    assert_eq!(Class::method_given("operations_peers", &[]), None);
    let scoped = manager_declared_fns(true);
    for name in ROLE.iter().chain(ROSTER) {
        let public = manager_pub_fns_cached().iter().any(|method| method == name);
        let declared = scoped.iter().any(|method| method == name);
        assert!(
            public || !declared || Class::method(name).is_none(),
            "{name}: a module-private raw method is not counted by name"
        );
    }
}

/// The review's bypass shapes: each must be counted.
#[test]
fn inferred_bindings_projections_and_facade_children_are_counted() {
    let accessor = census_of(
        "pub struct Selected;\n\
         impl Selected { pub fn membership_manager(&self) -> MembershipManager { todo!() } }\n\
         async fn f(s: &Selected) { let m = s.membership_manager(); let _ = m; }",
    );
    assert_eq!(
        accessor.get(&Class::Accessor),
        Some(&1),
        "a raw handle bound with an inferred type is counted at the call"
    );
    let raw_method = census_of(
        "impl ReplicationMonitor { pub fn metrics_handle(&self) -> PassiveRaftMetrics { todo!() } }\n\
         struct Pool;\n\
         impl Pool { fn metrics_handle(&self) -> Counters { todo!() } }\n\
         fn f(p: &Pool) { let _ = p.metrics_handle(); }",
    );
    assert_eq!(
        raw_method.get(&Class::Accessor),
        None,
        "a raw type's own method needs a raw receiver, which is counted where it is obtained"
    );
    let projection = census_of(
        "struct S<P: Parts> { serving: P::Fence }\n\
         fn f<P: Parts>(s: &S<P>) { let _ = &s.serving; }",
    );
    assert_eq!(
        projection.get(&Class::Serving),
        Some(&1),
        "a generic projection is unknown"
    );

    let facade = "pub(crate) struct Cluster { membership: MembershipManager }";
    let child = "fn f(c: &super::Cluster) { let _ = &c.membership; }";
    let dto = "pub(crate) struct Row { pub membership: Status }";
    let mut declarations = Declarations::default();
    declarations.read(facade, Scope::Facade);
    declarations.read(dto, Scope::Daemon);
    declarations.finish();
    assert_eq!(
        census_with(child, &declarations, true).get(&Class::Membership),
        Some(&1),
        "a child of the facade can name its private raw field, so it counts there"
    );
    assert_eq!(
        census_with(child, &declarations, false).get(&Class::Membership),
        None,
        "outside the facade tree the private field cannot be named"
    );

    let other_self = census_of(
        "enum E { ServingFence }\n\
         struct S;\n\
         impl S { fn f() -> Self::ServingFence { todo!() } }",
    );
    assert_eq!(
        other_self.get(&Class::Type),
        Some(&1),
        "Self:: is a variant only inside the impl of the enum that declares it"
    );
}

/// A crate this one cannot name fixes its own type parameters only through
/// the crates that expose its types, so its generic fields do not make a
/// field name unresolved; a raw type there still does, and a named crate's
/// generic field still does.
#[test]
fn an_unnameable_crate_s_generic_fields_are_resolved() {
    let site = "fn f(r: &Response) -> usize { r.membership.len() }";
    let generic = "pub struct Response<N> { pub membership: Membership<N> }";
    let proven = "pub struct Row { pub membership: Status }";

    let mut unnamed = Declarations::default();
    unnamed.read(proven, Scope::Daemon);
    unnamed.read_unnameable(generic);
    unnamed.finish();
    assert_eq!(
        census_with(site, &unnamed, false).get(&Class::Membership),
        None,
        "an unnameable crate's generic field is fixed by the crate that exposes it"
    );

    let mut named = Declarations::default();
    named.read(proven, Scope::Daemon);
    named.read(generic, Scope::Dependency);
    named.finish();
    assert_eq!(
        census_with(site, &named, false).get(&Class::Membership),
        Some(&1),
        "a named crate's generic field can be instantiated here, so it counts"
    );

    let mut raw = Declarations::default();
    raw.read(proven, Scope::Daemon);
    raw.read_unnameable("pub struct Holder { pub membership: MembershipManager }");
    raw.finish();
    assert_eq!(
        census_with(site, &raw, false).get(&Class::Membership),
        Some(&1),
        "a raw type in an unnameable crate still counts"
    );
}

/// Direct production dependencies are nameable across the entire census.
/// The daemon names Hiqlite directly and reaches OpenRaft through Hiqlite.
#[test]
fn nameable_packages_follow_this_crate_s_manifest() {
    let names = nameable_packages();
    assert!(names.contains("hiqlite"), "plurxd names hiqlite");
    assert!(names.contains("plurx-core"), "plurxd names plurx-core");
    assert!(
        !names.contains("openraft"),
        "plurxd reaches openraft only through hiqlite"
    );
}

/// Every other workspace and vendored crate's source is read, so no `pub`
/// raw field or accessor hides in a file the census skipped.
#[test]
fn every_dependency_source_parses() {
    let mut declarations = Declarations::default();
    read_dependencies(&mut declarations);
    assert_eq!(
        declarations.unparsed, 0,
        "a dependency source did not parse"
    );
}

/// The manager's public surface is read from plurx-core, so a new method is
/// counted the day it lands; the hand lists name only real methods.
#[test]
fn every_named_method_is_a_real_manager_method() {
    let all = manager_declared_fns(true);
    let public = manager_pub_fns();
    for name in ROLE.iter().chain(ROSTER) {
        assert!(
            !public.iter().any(|method| method == name),
            "raw method {name} must remain module-private"
        );
    }
    assert!(
        all.len() > 50,
        "the manager's methods were not found: {all:?}"
    );
    let retired = [
        "activity_peers",
        "activity_voter_count",
        "media_peers",
        "media_peers_for_route",
    ];
    for name in &retired {
        assert!(ROSTER.contains(name), "retired raw method remains reserved");
        assert!(
            !all.iter().any(|method| method == name),
            "retired raw method {name} must not return"
        );
    }
    for name in ROLE
        .iter()
        .chain(ROSTER)
        .filter(|name| !retired.contains(name))
    {
        assert!(
            all.iter().any(|method| method == name),
            "{name} is not a restricted manager method"
        );
    }
    for (name, reason) in NOT_CLUSTER {
        assert!(!reason.is_empty(), "{name}: a skip states its reason");
        assert!(
            all.iter().any(|method| method == name),
            "{name} is not a manager method"
        );
    }
    assert!(manager_methods()
        .iter()
        .any(|method| method == "promote_learner"));
    assert!(!manager_methods().iter().any(|method| method == "status"));
}

/// Whether a `cfg` predicate holds only in a `cluster` build or under test:
/// `feature = "cluster"`, `test`, an `all(..)` with one of them among its
/// terms, or an `any(..)` all of whose terms are. `not(..)` never is.
fn cfg_is_raft_or_test(meta: &syn::Meta) -> bool {
    match meta {
        syn::Meta::Path(path) => path.is_ident("test"),
        syn::Meta::NameValue(pair) => {
            pair.path.is_ident("feature")
                && matches!(
                    &pair.value,
                    syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(name), .. })
                        if name.value() == "cluster"
                )
        }
        syn::Meta::List(list) => {
            let Ok(terms) = list.parse_args_with(
                syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
            ) else {
                return false;
            };
            if list.path.is_ident("all") {
                terms.iter().any(cfg_is_raft_or_test)
            } else if list.path.is_ident("any") {
                !terms.is_empty() && terms.iter().all(cfg_is_raft_or_test)
            } else {
                false
            }
        }
    }
}

fn raft_or_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr
                .parse_args::<syn::Meta>()
                .is_ok_and(|meta| cfg_is_raft_or_test(&meta))
    })
}

/// Every [`BACKEND_ONLY`] spelling in `source` that a build without
/// `cluster` would compile.
fn backend_reach(source: &str) -> Vec<String> {
    struct Scan(Vec<String>);

    impl Scan {
        fn segment(&mut self, name: &str) {
            if BACKEND_ONLY.contains(&name) {
                self.0.push(name.to_owned());
            }
        }

        /// A type name counts wherever it appears; a module name only beside
        /// a `::`, so a field called `membership` is not a path.
        fn tokens(&mut self, tokens: TokenStream) {
            let tokens = tokens.into_iter().collect::<Vec<_>>();
            for (index, token) in tokens.iter().enumerate() {
                match token {
                    TokenTree::Group(group) => self.tokens(group.stream()),
                    TokenTree::Ident(ident) => {
                        let name = ident.to_string();
                        let lowercase = name.starts_with(|c: char| c.is_ascii_lowercase());
                        let colons = |at: Option<&TokenTree>| matches!(at, Some(TokenTree::Punct(punct)) if punct.as_char() == ':');
                        let pathed = colons(tokens.get(index + 1))
                            || index
                                .checked_sub(1)
                                .is_some_and(|before| colons(tokens.get(before)));
                        if !lowercase || pathed {
                            self.segment(&name);
                        }
                    }
                    TokenTree::Punct(_) | TokenTree::Literal(_) => {}
                }
            }
        }

        /// `by_backend!(backend, raft(..) => answer, local(..) => answer)`:
        /// the `raft` arm is compiled only in a `cluster` build.
        fn by_backend(&mut self, tokens: TokenStream) {
            let mut arm = TokenStream::new();
            let mut arms = Vec::new();
            for token in tokens {
                if matches!(&token, TokenTree::Punct(punct) if punct.as_char() == ',') {
                    arms.push(std::mem::take(&mut arm));
                } else {
                    arm.extend([token]);
                }
            }
            arms.push(arm);
            for arm in arms {
                let raft = matches!(
                    arm.clone().into_iter().next(),
                    Some(TokenTree::Ident(ident)) if ident == "raft"
                );
                if !raft {
                    self.tokens(arm);
                }
            }
        }
    }

    impl<'ast> Visit<'ast> for Scan {
        fn visit_item(&mut self, item: &'ast syn::Item) {
            let attrs = match item {
                syn::Item::Const(item) => &item.attrs,
                syn::Item::Enum(item) => &item.attrs,
                syn::Item::Fn(item) => &item.attrs,
                syn::Item::Impl(item) => &item.attrs,
                syn::Item::Mod(item) => &item.attrs,
                syn::Item::Static(item) => &item.attrs,
                syn::Item::Struct(item) => &item.attrs,
                syn::Item::Trait(item) => &item.attrs,
                syn::Item::Type(item) => &item.attrs,
                syn::Item::Use(item) => &item.attrs,
                // The macro's own definition is checked where it expands.
                syn::Item::Macro(item) if item.mac.path.is_ident("macro_rules") => return,
                syn::Item::Macro(item) => &item.attrs,
                _ => return syn::visit::visit_item(self, item),
            };
            if !raft_or_test(attrs) {
                syn::visit::visit_item(self, item);
            }
        }
        fn visit_impl_item(&mut self, item: &'ast syn::ImplItem) {
            let attrs = match item {
                syn::ImplItem::Const(item) => &item.attrs,
                syn::ImplItem::Fn(item) => &item.attrs,
                syn::ImplItem::Type(item) => &item.attrs,
                syn::ImplItem::Macro(item) => &item.attrs,
                _ => return syn::visit::visit_impl_item(self, item),
            };
            if !raft_or_test(attrs) {
                syn::visit::visit_impl_item(self, item);
            }
        }
        fn visit_field(&mut self, field: &'ast syn::Field) {
            if !raft_or_test(&field.attrs) {
                syn::visit::visit_field(self, field);
            }
        }
        fn visit_variant(&mut self, variant: &'ast syn::Variant) {
            if !raft_or_test(&variant.attrs) {
                syn::visit::visit_variant(self, variant);
            }
        }
        fn visit_field_value(&mut self, field: &'ast syn::FieldValue) {
            if !raft_or_test(&field.attrs) {
                syn::visit::visit_field_value(self, field);
            }
        }
        fn visit_arm(&mut self, arm: &'ast syn::Arm) {
            if !raft_or_test(&arm.attrs) {
                syn::visit::visit_arm(self, arm);
            }
        }
        fn visit_local(&mut self, local: &'ast syn::Local) {
            if !raft_or_test(&local.attrs) {
                syn::visit::visit_local(self, local);
            }
        }
        fn visit_stmt(&mut self, stmt: &'ast syn::Stmt) {
            let gated = match stmt {
                syn::Stmt::Expr(expr, _) => raft_or_test(expr_attrs(expr)),
                syn::Stmt::Macro(mac) => raft_or_test(&mac.attrs),
                _ => false,
            };
            if !gated {
                syn::visit::visit_stmt(self, stmt);
            }
        }
        fn visit_path(&mut self, path: &'ast syn::Path) {
            for segment in &path.segments {
                self.segment(&segment.ident.to_string());
            }
            syn::visit::visit_path(self, path);
        }
        fn visit_macro(&mut self, mac: &'ast syn::Macro) {
            if mac.path.is_ident("by_backend") {
                self.by_backend(mac.tokens.clone());
            } else {
                self.tokens(mac.tokens.clone());
            }
        }
    }

    let file = syn::parse_file(source).expect("the facade parses");
    let mut scan = Scan(Vec::new());
    scan.visit_file(&file);
    scan.0
}

#[test]
fn the_standalone_backend_reaches_no_cluster_mechanism() {
    // The split moved the facade into plurxd-cluster; scan the file the
    // facade's exemption names.
    let facade = census_path(
        EXEMPT
            .iter()
            .find(|(_, reason)| *reason == "the facade itself")
            .expect("the facade is exempt")
            .0,
    );
    let source = std::fs::read_to_string(facade).expect("read the facade");
    let found = backend_reach(&source);
    assert!(
        found.is_empty(),
        "cluster.rs names a cluster mechanism outside `cfg(feature = \"cluster\")` and \
         the `raft(..)` arm of `by_backend!`; a standalone build would not compile it, \
         and a standalone node must not reach it: {found:?}"
    );
}

#[test]
fn the_backend_scan_sees_what_a_standalone_build_compiles() {
    assert_eq!(
        backend_reach("fn f() { let _ = hiqlite::Client::new(); }"),
        ["hiqlite"]
    );
    assert_eq!(
        backend_reach("struct S { manager: MembershipManager }"),
        ["MembershipManager"]
    );
    assert!(backend_reach(
        "#[cfg(feature = \"cluster\")] fn f() { let _: MembershipManager; }\n\
         #[cfg(all(test, feature = \"cluster\"))] mod t { use hiqlite::Client; }\n\
         struct S { #[cfg(feature = \"cluster\")] inner: Option<RosterDirectory> }"
    )
    .is_empty());
    assert_eq!(
        backend_reach("#[cfg(not(feature = \"cluster\"))] fn f() { let _: JobControl; }"),
        ["JobControl"]
    );
    assert!(backend_reach(
        "fn f(c: &C) -> R { by_backend!(&c.backend, \
         raft(raft) => plurx_core::cluster::membership::Deployment::Replicated, unavailable) }"
    )
    .is_empty());
    assert!(backend_reach(
        "fn f() -> plurx_core::cluster::membership_types::PeerDirectoryReadCounts { Default::default() }"
    )
    .is_empty());
    assert_eq!(
        backend_reach(
            "fn f(c: &C) -> R { by_backend!(&c.backend, raft(raft) => raft.membership.x(), \
             local(_) => ReplicationMonitor::sqlite()) }"
        ),
        ["ReplicationMonitor"]
    );
    assert_eq!(
        backend_reach(
            "fn f() { tracing::info!(\"{}\", plurx_core::cluster::migration::X); \
             let membership = 1; let _ = cluster.membership_types; }"
        ),
        ["migration"]
    );
}
