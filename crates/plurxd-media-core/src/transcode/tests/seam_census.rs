//! TRANSCODE-DECOMPOSITION-PLAN §7 Q3: the `syn` pass over the test-only
//! seams in shipping code.
//!
//! `validation/cfg_test_census.py` classifies each literal `#[cfg(test)]` by
//! the first line it gates, which mis-files `match` arms and struct-literal
//! initialisers as fields and cannot tell a pause from a fault. This pass
//! parses every production source file in the workspace and classifies each
//! gated statement inside a shipping function by what it does:
//!
//! - `pause`: it waits on a rendezvous or a delay (`wait`, `notified`,
//!   `recv`, `acquire`, `changed`, `sleep`, `yield_now`, or awaiting a held
//!   receiver). These are ordering pauses, the hook-trait candidates of §3.9.
//! - `fault`: it injects a failure (`Err(..)`, `?` on a test-only call,
//!   `panic!`, a `pending()` hang). These are the one-shot faults, the
//!   `fail`-crate candidates of §3.9.
//! - `override`: it substitutes a value or a result the production code then
//!   uses (an assignment, or an early `return`/`break`/`continue` of a
//!   test-supplied value) — an alternate implementation, not a fault.
//! - `record`: it only records what happened for a test to read (counters,
//!   pushes, notifications without a wait).
//! - `plumbing`: a `let` that only carries a slot to one of the above.
//!
//! Gated struct fields, struct-literal initialisers and `match` arms are
//! counted apart from statements, each against the owner that holds it.
//! Test-only gates include `test` and `feature = "test-support"`. A single
//! test-only condition suffices in `all`, while every branch of `any` must
//! be test-only. Skip gated items, test functions, and files reached only
//! through test-only modules or their includes.
//!
//! Run `cargo test -p plurxd-media-core --lib seam_census -- --nocapture` to
//! print the table the plan records.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use syn::visit::Visit;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Seam {
    Pause,
    Fault,
    Override,
    Record,
    Plumbing,
    Field,
    Initialiser,
    Arm,
}

impl Seam {
    const ALL: [Seam; 8] = [
        Seam::Pause,
        Seam::Fault,
        Seam::Override,
        Seam::Record,
        Seam::Plumbing,
        Seam::Field,
        Seam::Initialiser,
        Seam::Arm,
    ];

    fn label(self) -> &'static str {
        match self {
            Seam::Pause => "pause",
            Seam::Fault => "fault",
            Seam::Override => "override",
            Seam::Record => "record",
            Seam::Plumbing => "plumbing",
            Seam::Field => "field",
            Seam::Initialiser => "initialiser",
            Seam::Arm => "arm",
        }
    }
}

/// One gated site: the file, the owner (`Type::method`, a free function, or
/// the struct that holds a field) and its class.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Site {
    file: String,
    owner: String,
    seam: Seam,
}

/// A disjunction is test-only only when every alternative is test-only.
/// In particular, a platform alternative can enable code in production.
fn test_predicate(meta: &syn::Meta) -> bool {
    if meta.path().is_ident("test") {
        return true;
    }
    if let syn::Meta::NameValue(value) = meta {
        return value.path.is_ident("feature")
            && matches!(&value.value, syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(name), ..
            }) if name.value() == "test-support");
    }
    let syn::Meta::List(list) = meta else {
        return false;
    };
    let Ok(terms) = list.parse_args_with(
        syn::punctuated::Punctuated::<syn::Meta, syn::Token![,]>::parse_terminated,
    ) else {
        return false;
    };
    if list.path.is_ident("all") {
        terms.iter().any(test_predicate)
    } else {
        list.path.is_ident("any") && !terms.is_empty() && terms.iter().all(test_predicate)
    }
}

fn cfg_test(attributes: &[syn::Attribute]) -> bool {
    attributes.iter().any(|attribute| {
        attribute.path().is_ident("cfg")
            && attribute
                .parse_args::<syn::Meta>()
                .is_ok_and(|meta| test_predicate(&meta))
    })
}

fn test_function(attributes: &[syn::Attribute]) -> bool {
    cfg_test(attributes)
        || attributes.iter().any(|attribute| {
            attribute
                .path()
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "test")
        })
}

fn expression_attributes(expression: &syn::Expr) -> &[syn::Attribute] {
    macro_rules! attributes {
        ($($variant:ident),*) => {
            match expression {
                $(syn::Expr::$variant(inner) => &inner.attrs,)*
                _ => &[],
            }
        };
    }
    attributes!(
        Array, Assign, Async, Await, Binary, Block, Break, Call, Cast, Closure, Const, Continue,
        Field, ForLoop, Group, If, Index, Let, Lit, Loop, Macro, Match, MethodCall, Paren, Path,
        Range, Reference, Repeat, Return, Struct, Try, Tuple, Unary, Unsafe, While
    )
}

const WAITS: &[&str] = &[
    "wait",
    "notified",
    "recv",
    "recv_timeout",
    "acquire",
    "acquire_owned",
    "changed",
    "sleep",
    "sleep_until",
    "yield_now",
];

const FAULT_MACROS: &[&str] = &["panic", "unreachable", "todo", "unimplemented", "bail"];

/// Calls that manufacture a failure or a hang.
const FAULT_CALLS: &[&str] = &["Err", "pending", "from_raw_os_error"];

/// What one gated statement does, gathered over its whole syntax tree.
#[derive(Default)]
struct Effects {
    waits: bool,
    faults: bool,
    assigns: bool,
    calls: bool,
}

impl<'ast> Visit<'ast> for Effects {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if WAITS.contains(&call.method.to_string().as_str()) {
            self.waits = true;
        }
        self.calls = true;
        syn::visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let syn::Expr::Path(path) = call.func.as_ref() {
            if let Some(last) = path.path.segments.last() {
                let name = last.ident.to_string();
                if WAITS.contains(&name.as_str()) {
                    self.waits = true;
                }
                if FAULT_CALLS.contains(&name.as_str()) {
                    self.faults = true;
                }
            }
        }
        self.calls = true;
        syn::visit::visit_expr_call(self, call);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if let Some(last) = mac.path.segments.last() {
            if FAULT_MACROS.contains(&last.ident.to_string().as_str()) {
                self.faults = true;
            }
        }
        self.calls = true;
    }

    fn visit_expr_await(&mut self, expression: &'ast syn::ExprAwait) {
        // Awaiting a held receiver or future (`release.await`) is a
        // rendezvous; awaiting a call is judged by the call.
        if matches!(
            expression.base.as_ref(),
            syn::Expr::Path(_) | syn::Expr::Field(_)
        ) {
            self.waits = true;
        }
        syn::visit::visit_expr_await(self, expression);
    }

    fn visit_expr_return(&mut self, expression: &'ast syn::ExprReturn) {
        self.assigns = true;
        syn::visit::visit_expr_return(self, expression);
    }

    fn visit_expr_try(&mut self, expression: &'ast syn::ExprTry) {
        self.faults = true;
        syn::visit::visit_expr_try(self, expression);
    }

    fn visit_expr_break(&mut self, expression: &'ast syn::ExprBreak) {
        self.assigns = true;
        syn::visit::visit_expr_break(self, expression);
    }

    fn visit_expr_continue(&mut self, expression: &'ast syn::ExprContinue) {
        self.assigns = true;
        syn::visit::visit_expr_continue(self, expression);
    }

    fn visit_expr_assign(&mut self, expression: &'ast syn::ExprAssign) {
        self.assigns = true;
        syn::visit::visit_expr_assign(self, expression);
    }

    fn visit_expr_binary(&mut self, expression: &'ast syn::ExprBinary) {
        use syn::BinOp::*;
        if matches!(
            expression.op,
            AddAssign(_)
                | SubAssign(_)
                | MulAssign(_)
                | DivAssign(_)
                | RemAssign(_)
                | BitXorAssign(_)
                | BitAndAssign(_)
                | BitOrAssign(_)
                | ShlAssign(_)
                | ShrAssign(_)
        ) {
            self.assigns = true;
        }
        syn::visit::visit_expr_binary(self, expression);
    }
}

fn classify_statement(statement: &syn::Stmt) -> Seam {
    let mut effects = Effects::default();
    effects.visit_stmt(statement);
    if effects.waits {
        Seam::Pause
    } else if effects.faults {
        Seam::Fault
    } else if effects.assigns {
        Seam::Override
    } else if matches!(statement, syn::Stmt::Local(_)) {
        Seam::Plumbing
    } else if effects.calls {
        Seam::Record
    } else {
        Seam::Plumbing
    }
}

fn type_name(ty: &syn::Type) -> String {
    match ty {
        syn::Type::Path(path) => path
            .path
            .segments
            .last()
            .map_or_else(String::new, |segment| segment.ident.to_string()),
        _ => "_".to_owned(),
    }
}

/// Walks one production file, skipping test-only items.
struct Census<'a> {
    file: &'a str,
    impl_type: Vec<String>,
    function: Vec<String>,
    sites: Vec<Site>,
}

impl Census<'_> {
    fn owner(&self) -> String {
        match (self.impl_type.last(), self.function.last()) {
            (Some(ty), Some(function)) => format!("{ty}::{function}"),
            (None, Some(function)) => function.clone(),
            (Some(ty), None) => ty.clone(),
            (None, None) => "<module>".to_owned(),
        }
    }

    fn record(&mut self, owner: String, seam: Seam) {
        self.sites.push(Site {
            file: self.file.to_owned(),
            owner,
            seam,
        });
    }
}

impl<'ast> Visit<'ast> for Census<'_> {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if !cfg_test(&item.attrs) {
            syn::visit::visit_item_mod(self, item);
        }
    }

    fn visit_item_impl(&mut self, item: &'ast syn::ItemImpl) {
        if cfg_test(&item.attrs) {
            return;
        }
        self.impl_type.push(type_name(&item.self_ty));
        syn::visit::visit_item_impl(self, item);
        self.impl_type.pop();
    }

    fn visit_item_trait(&mut self, item: &'ast syn::ItemTrait) {
        if cfg_test(&item.attrs) {
            return;
        }
        self.impl_type.push(item.ident.to_string());
        syn::visit::visit_item_trait(self, item);
        self.impl_type.pop();
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if test_function(&item.attrs) {
            return;
        }
        // A function nested in a method is its own owner.
        self.function.push(item.sig.ident.to_string());
        let outer = std::mem::take(&mut self.impl_type);
        syn::visit::visit_item_fn(self, item);
        self.impl_type = outer;
        self.function.pop();
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if test_function(&item.attrs) {
            return;
        }
        self.function.push(item.sig.ident.to_string());
        syn::visit::visit_impl_item_fn(self, item);
        self.function.pop();
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        if test_function(&item.attrs) {
            return;
        }
        self.function.push(item.sig.ident.to_string());
        syn::visit::visit_trait_item_fn(self, item);
        self.function.pop();
    }

    fn visit_item_struct(&mut self, item: &'ast syn::ItemStruct) {
        if cfg_test(&item.attrs) {
            return;
        }
        let owner = item.ident.to_string();
        for field in &item.fields {
            if cfg_test(&field.attrs) {
                self.record(owner.clone(), Seam::Field);
            }
        }
        syn::visit::visit_item_struct(self, item);
    }

    fn visit_item_enum(&mut self, item: &'ast syn::ItemEnum) {
        if cfg_test(&item.attrs) {
            return;
        }
        let owner = item.ident.to_string();
        for variant in &item.variants {
            if cfg_test(&variant.attrs) {
                self.record(owner.clone(), Seam::Field);
            }
        }
        syn::visit::visit_item_enum(self, item);
    }

    fn visit_item(&mut self, item: &'ast syn::Item) {
        // Test-only consts, statics, uses, types and macros are helpers, not
        // seams (§3.9 "What is not migrated").
        let skip = match item {
            syn::Item::Const(inner) => cfg_test(&inner.attrs),
            syn::Item::Static(inner) => cfg_test(&inner.attrs),
            syn::Item::Use(inner) => cfg_test(&inner.attrs),
            syn::Item::Type(inner) => cfg_test(&inner.attrs),
            syn::Item::Macro(inner) => cfg_test(&inner.attrs),
            _ => false,
        };
        if !skip {
            syn::visit::visit_item(self, item);
        }
    }

    fn visit_expr_struct(&mut self, expression: &'ast syn::ExprStruct) {
        let owner = expression
            .path
            .segments
            .last()
            .map_or_else(String::new, |segment| segment.ident.to_string());
        let owner = if owner == "Self" {
            self.impl_type.last().cloned().unwrap_or(owner)
        } else {
            owner
        };
        for field in &expression.fields {
            if cfg_test(&field.attrs) {
                self.record(owner.clone(), Seam::Initialiser);
            }
        }
        syn::visit::visit_expr_struct(self, expression);
    }

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        if cfg_test(&arm.attrs) {
            let owner = self.owner();
            self.record(owner, Seam::Arm);
            return;
        }
        syn::visit::visit_arm(self, arm);
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        for statement in &block.stmts {
            let (attributes, item) = match statement {
                syn::Stmt::Local(local) => (&local.attrs[..], false),
                syn::Stmt::Macro(mac) => (&mac.attrs[..], false),
                syn::Stmt::Expr(expression, _) => (expression_attributes(expression), false),
                syn::Stmt::Item(_) => (&[][..], true),
            };
            if item {
                self.visit_stmt(statement);
            } else if cfg_test(attributes) {
                let owner = self.owner();
                self.record(owner, classify_statement(statement));
            } else {
                self.visit_stmt(statement);
            }
        }
    }
}

fn census_of(file: &str, syntax: &syn::File) -> Vec<Site> {
    let mut census = Census {
        file,
        impl_type: Vec::new(),
        function: Vec::new(),
        sites: Vec::new(),
    };
    census.visit_file(syntax);
    census.sites
}

fn path_attribute(attributes: &[syn::Attribute]) -> Option<String> {
    attributes
        .iter()
        .find_map(|attribute| match &attribute.meta {
            syn::Meta::NameValue(pair) if pair.path.is_ident("path") => match &pair.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(literal),
                    ..
                }) => Some(literal.value()),
                _ => None,
            },
            _ => None,
        })
}

/// The files a `mod name;` declaration in `declaring` can load.
fn module_file(declaring: &Path, item: &syn::ItemMod) -> Option<PathBuf> {
    let directory = declaring.parent()?;
    if let Some(path) = path_attribute(&item.attrs) {
        return Some(directory.join(path));
    }
    let name = item.ident.to_string();
    let stem = declaring.file_stem()?.to_string_lossy().into_owned();
    [
        directory.join(&stem).join(format!("{name}.rs")),
        directory.join(&stem).join(&name).join("mod.rs"),
        directory.join(format!("{name}.rs")),
        directory.join(&name).join("mod.rs"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

/// Every out-of-line module declared under `#[cfg(test)]`, and every file a
/// test-only file declares or `include!`s.
struct TestFiles<'a> {
    declaring: &'a Path,
    test_only_file: bool,
    depth_test: usize,
    found: Vec<PathBuf>,
}

impl<'ast> Visit<'ast> for TestFiles<'_> {
    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        let test = cfg_test(&item.attrs);
        if item.content.is_none() {
            if self.test_only_file || self.depth_test > 0 || test {
                if let Some(file) = module_file(self.declaring, item) {
                    self.found.push(file);
                }
            }
            return;
        }
        if test {
            self.depth_test += 1;
        }
        syn::visit::visit_item_mod(self, item);
        if test {
            self.depth_test -= 1;
        }
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if !(self.test_only_file || self.depth_test > 0) || !mac.path.is_ident("include") {
            return;
        }
        if let Ok(literal) = mac.parse_body::<syn::LitStr>() {
            if let Some(directory) = self.declaring.parent() {
                self.found.push(directory.join(literal.value()));
            }
        }
    }
}

fn rust_sources(root: &Path, sources: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(root).expect("source directory") {
        let path = entry.expect("source entry").path();
        if path.is_dir() {
            rust_sources(&path, sources);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            sources.push(path);
        }
    }
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The census of every production file under `crates/*/src`, and how many
/// test-only files it skipped.
fn workspace_census(workspace: &Path) -> (Vec<Site>, usize, usize) {
    let mut sources = Vec::new();
    let mut crates: Vec<PathBuf> = std::fs::read_dir(workspace.join("crates"))
        .expect("workspace crates")
        .map(|entry| entry.expect("crate entry").path().join("src"))
        .filter(|path| path.is_dir())
        .collect();
    crates.sort();
    for source in &crates {
        rust_sources(source, &mut sources);
    }
    sources.sort();
    let parsed: BTreeMap<PathBuf, syn::File> = sources
        .iter()
        .map(|path| {
            let text = std::fs::read_to_string(path).expect("Rust source");
            let syntax = syn::parse_file(&text)
                .unwrap_or_else(|error| panic!("{} parses: {error}", path.display()));
            (canonical(path), syntax)
        })
        .collect();
    let mut test_only: BTreeSet<PathBuf> = BTreeSet::new();
    let mut frontier: Vec<(PathBuf, bool)> =
        parsed.keys().map(|path| (path.clone(), false)).collect();
    while let Some((path, test_only_file)) = frontier.pop() {
        let Some(syntax) = parsed.get(&path) else {
            continue;
        };
        let mut finder = TestFiles {
            declaring: &path,
            test_only_file,
            depth_test: 0,
            found: Vec::new(),
        };
        finder.visit_file(syntax);
        for file in finder.found {
            let file = canonical(&file);
            if test_only.insert(file.clone()) {
                frontier.push((file, true));
            }
        }
    }
    let mut sites = Vec::new();
    let mut production = 0;
    for (path, syntax) in &parsed {
        if test_only.contains(path) {
            continue;
        }
        production += 1;
        let relative = path
            .strip_prefix(canonical(workspace))
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        sites.extend(census_of(&relative, syntax));
    }
    let skipped = parsed
        .keys()
        .filter(|path| test_only.contains(*path))
        .count();
    (sites, production, skipped)
}

fn render(sites: &[Site], production: usize, skipped: usize) -> String {
    let mut out = format!(
        "seam census (syn): {production} production files, {skipped} test-only files skipped\n"
    );
    let mut totals: BTreeMap<Seam, usize> = BTreeMap::new();
    let mut owners: BTreeMap<(&str, &str), BTreeMap<Seam, usize>> = BTreeMap::new();
    for site in sites {
        *totals.entry(site.seam).or_default() += 1;
        *owners
            .entry((site.file.as_str(), site.owner.as_str()))
            .or_default()
            .entry(site.seam)
            .or_default() += 1;
    }
    out.push_str("class,count\n");
    for seam in Seam::ALL {
        out.push_str(&format!(
            "{},{}\n",
            seam.label(),
            totals.get(&seam).copied().unwrap_or(0)
        ));
    }
    out.push_str("file,owner");
    for seam in Seam::ALL {
        out.push(',');
        out.push_str(seam.label());
    }
    out.push('\n');
    for ((file, owner), counts) in owners {
        out.push_str(&format!("{file},{owner}"));
        for seam in Seam::ALL {
            out.push_str(&format!(",{}", counts.get(&seam).copied().unwrap_or(0)));
        }
        out.push('\n');
    }
    out
}

fn fixture_census(source: &str) -> Vec<(String, Seam)> {
    let syntax = syn::parse_file(source).expect("census fixture is valid Rust");
    census_of("fixture.rs", &syntax)
        .into_iter()
        .map(|site| (site.owner, site.seam))
        .collect()
}

#[test]
fn seam_census_classifies_pauses_faults_and_the_rest() {
    let shared = fixture_census(
        &r#"
        struct Shared {
            #[cfg(feature = "test-support")]
            hook: bool,
        }
        #[cfg(feature = "test-support")]
        fn helper() {
            #[cfg(TEST)]
            PAUSE.wait();
        }
        #[cfg(any(TEST, feature = "test-support"))]
        impl Shared {
            fn helper() {
                #[cfg(TEST)]
                PAUSE.wait();
            }
        }
        fn dispatch() {
            match command {
                #[cfg(any(TEST, feature = "test-support"))]
                Command::Hook => (),
                _ => (),
            }
        }
        fn owner() {
            #[cfg(any(TEST, feature = "test-support"))]
            CALLS.fetch_add(1, SeqCst);
            #[cfg(all(any(feature = "test-support", TEST), target_os = "linux"))]
            CALLS.fetch_add(1, SeqCst);
            #[cfg(any(TEST, target_os = "linux"))]
            CALLS.fetch_add(1, SeqCst);
            #[cfg(any(feature = "test-support", feature = "shipping"))]
            CALLS.fetch_add(1, SeqCst);
        }
    "#
        .replace("TEST", "test"),
    );
    assert_eq!(
        shared,
        vec![
            ("Shared".to_owned(), Seam::Field),
            ("dispatch".to_owned(), Seam::Arm),
            ("owner".to_owned(), Seam::Record),
            ("owner".to_owned(), Seam::Record),
        ]
    );

    // Spelled `cfg(TEST)` here and swapped before parsing, so the line census
    // (`validation/cfg_test_census.py`), which reads source lines, does not
    // count this fixture's text as seams in this file.
    let sites = fixture_census(
        &r#"
        struct Owner {
            live: u32,
            #[cfg(TEST)]
            pause: Mutex<Option<Arc<Barrier>>>,
        }
        enum Command {
            Run,
            #[cfg(TEST)]
            Inject,
        }
        impl Owner {
            fn new() -> Self {
                Self {
                    live: 0,
                    #[cfg(TEST)]
                    pause: Mutex::new(None),
                }
            }
            async fn run(&self, command: Command) -> Result<(), String> {
                #[cfg(TEST)]
                let pause = self.pause.lock().unwrap().take();
                #[cfg(TEST)]
                if let Some(pause) = pause {
                    pause.wait().await;
                }
                #[cfg(TEST)]
                sleep(test_delay()).await;
                #[cfg(TEST)]
                if let Some(release) = self.release.take() {
                    let _ = release.await;
                }
                #[cfg(TEST)]
                if FAIL_NEXT.swap(false, SeqCst) {
                    return Err("injected".into());
                }
                #[cfg(TEST)]
                fail_once()?;
                #[cfg(TEST)]
                if let Some(result) = self.scripted.take() {
                    return result;
                }
                #[cfg(all(TEST, target_os = "linux"))]
                if HANG.load(SeqCst) {
                    return std::future::pending().await;
                }
                let mut limit = 3;
                #[cfg(TEST)]
                {
                    limit = 1;
                }
                #[cfg(TEST)]
                CALLS.fetch_add(1, SeqCst);
                match command {
                    Command::Run => Ok(()),
                    #[cfg(TEST)]
                    Command::Inject => Err("injected".into()),
                }
            }
            #[cfg(TEST)]
            fn test_helper(&self) {
                #[cfg(TEST)]
                CALLS.fetch_add(1, SeqCst);
            }
        }
        fn free() {
            #[cfg(TEST)]
            CALLS.fetch_add(1, SeqCst);
        }
        #[test]
        fn a_test() {
            #[cfg(TEST)]
            CALLS.fetch_add(1, SeqCst);
        }
        #[cfg(TEST)]
        mod tests {
            fn helper() {
                #[cfg(TEST)]
                CALLS.fetch_add(1, SeqCst);
            }
        }
        "#
        .replace("TEST", "test"),
    );
    let expected: Vec<(String, Seam)> = [
        ("Owner", Seam::Field),
        ("Command", Seam::Field),
        ("Owner", Seam::Initialiser),
        ("Owner::run", Seam::Plumbing),
        ("Owner::run", Seam::Pause),
        ("Owner::run", Seam::Pause),
        ("Owner::run", Seam::Pause),
        ("Owner::run", Seam::Fault),
        ("Owner::run", Seam::Fault),
        ("Owner::run", Seam::Override),
        ("Owner::run", Seam::Fault),
        ("Owner::run", Seam::Override),
        ("Owner::run", Seam::Record),
        ("Owner::run", Seam::Arm),
        ("free", Seam::Record),
    ]
    .into_iter()
    .map(|(owner, seam)| (owner.to_owned(), seam))
    .collect();
    assert_eq!(sites, expected);
}

#[test]
fn seam_census_skips_files_reached_only_through_test_modules() {
    let root = crate::test_tempdir().expect("census root");
    let source = root.path().join("crates/demo/src");
    std::fs::create_dir_all(source.join("owner")).expect("source tree");
    std::fs::write(
        source.join("lib.rs"),
        "#[cfg(any(test, feature = \"test-support\"))]\nmod shared;\nmod owner;\n#[cfg(test)]\n#[path = \"owner/tests.rs\"]\nmod tests;\n\
         fn shipping() {\n    #[cfg(test)]\n    CALLS.fetch_add(1, SeqCst);\n}\n",
    )
    .expect("lib.rs");
    std::fs::write(source.join("shared.rs"), "fn shared() {}").expect("shared.rs");
    std::fs::write(
        source.join("owner.rs"),
        "#[cfg(test)]\nmod inner;\nfn owned() {\n    #[cfg(test)]\n    PAUSE.wait();\n}\n",
    )
    .expect("owner.rs");
    std::fs::write(
        source.join("owner/inner.rs"),
        "fn helper() {\n    #[cfg(test)]\n    PAUSE.wait();\n}\n",
    )
    .expect("owner/inner.rs");
    std::fs::write(
        source.join("owner/tests.rs"),
        "include!(\"chunk.rs\");\nfn helper() {\n    #[cfg(test)]\n    PAUSE.wait();\n}\n",
    )
    .expect("owner/tests.rs");
    std::fs::write(
        source.join("owner/chunk.rs"),
        "fn chunk() {\n    #[cfg(test)]\n    PAUSE.wait();\n}\n",
    )
    .expect("owner/chunk.rs");
    let (sites, production, skipped) = workspace_census(root.path());
    assert_eq!((production, skipped), (2, 4));
    let owners: Vec<(&str, Seam)> = sites
        .iter()
        .map(|site| (site.owner.as_str(), site.seam))
        .collect();
    assert_eq!(owners, [("shipping", Seam::Record), ("owned", Seam::Pause)]);
}

/// The §7 Q3 census of the workspace, printed for the plan. It pins only what
/// M8 has migrated: an owner whose seams became a hook trait keeps none.
/// Whether a census file belongs to the HLS route group (D-M8-J): the
/// parent `http/hls.rs` or any file under `http/hls/`.
fn http_hls_route_file(file: &str) -> bool {
    file.ends_with("/http/hls.rs") || file.contains("/http/hls/")
}

#[test]
fn http_hls_route_sites_are_recognised_in_the_parent_and_every_child() {
    // The workspace assertion that the route group keeps no site is only as
    // good as this predicate: a gated site in the parent `http/hls.rs` or in
    // any file under `http/hls/`, `subtitle_playlist.rs` included, must
    // count. Spelled `cfg(TEST)` and swapped before parsing, as above.
    let source = r#"
        async fn complete_subtitle_playlist_response(state: &AppState) {
            #[cfg(TEST)]
            state
                .transcode
                .pause_subtitle_playlist_commit_for_test()
                .await;
        }
        async fn new_route(state: &AppState) {
            #[cfg(TEST)]
            state.transcode.pause_new_route_for_test().await;
        }
        "#
    .replace("cfg(TEST)", "cfg(test)");
    let syntax = syn::parse_file(&source).expect("census fixture is valid Rust");
    let counted = |file: &str| -> Vec<String> {
        census_of(file, &syntax)
            .into_iter()
            .filter(|site| http_hls_route_file(&site.file))
            .map(|site| site.owner)
            .collect()
    };
    let both = ["complete_subtitle_playlist_response", "new_route"];
    assert_eq!(counted("crates/plurxd-http/src/http/hls.rs"), both);
    assert_eq!(counted("crates/plurxd-http/src/http/hls/new_file.rs"), both);
    assert_eq!(
        counted("crates/plurxd-http/src/http/hls/subtitle_playlist.rs"),
        both,
        "no file of the route group is exempt"
    );
    assert!(counted("crates/plurxd-http/src/http/hlsx.rs").is_empty());
    assert!(counted("crates/plurxd-http/src/http/other.rs").is_empty());
}

/// Whether a census owner is `TranscodeManager` itself: the struct, one of
/// its methods, or its hooks trait.
fn transcode_manager_site(owner: &str) -> bool {
    owner.starts_with("TranscodeManager")
}

#[test]
fn transcode_manager_sites_are_recognised_wherever_the_manager_gates() {
    // The workspace assertion that `TranscodeManager` keeps no site is only
    // as good as this predicate: a gated field, a gated statement in a
    // method and a gated default in the hooks trait must each count. Spelled
    // `cfg(TEST)` and swapped before parsing, as above.
    let sites = fixture_census(
        &r#"
        struct TranscodeManager {
            live: u32,
            #[cfg(TEST)]
            pause: u32,
        }
        impl TranscodeManager {
            fn resolve_movie_plan_with_qualification(&self) {
                #[cfg(TEST)]
                if self.live == 0 {
                    self.fallback();
                }
            }
        }
        trait TranscodeManagerHooks {
            fn point(&self) {
                #[cfg(TEST)]
                PAUSE.wait();
            }
        }
        struct Other {
            #[cfg(TEST)]
            pause: u32,
        }
        "#
        .replace("cfg(TEST)", "cfg(test)"),
    );
    let manager: Vec<&str> = sites
        .iter()
        .filter(|(owner, _)| transcode_manager_site(owner))
        .map(|(owner, _)| owner.as_str())
        .collect();
    assert_eq!(
        manager,
        [
            "TranscodeManager",
            "TranscodeManager::resolve_movie_plan_with_qualification",
            "TranscodeManagerHooks::point",
        ],
        "every gated manager site is recognised: {sites:?}"
    );
    assert!(sites.iter().any(|(owner, _)| owner == "Other"));
}

/// Verify that the one remaining manager record observes the actual Source
/// Activity hook only in a cfg(test) block. The census site pin below would
/// reject removing that block's attribute; this also rejects an ungated copy
/// of the hook in the same production method.
#[derive(Default)]
struct SourceActivityHookGuard {
    in_method: bool,
    test_depth: usize,
    methods: usize,
    hook_reads: usize,
    gated_hook_reads: usize,
}

impl<'ast> Visit<'ast> for SourceActivityHookGuard {
    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        if item.sig.ident != "prepare_source_encoded_recipe" {
            return;
        }
        self.methods += 1;
        self.in_method = true;
        syn::visit::visit_impl_item_fn(self, item);
        self.in_method = false;
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        if !self.in_method {
            return;
        }
        for statement in &block.stmts {
            let attributes: &[syn::Attribute] = match statement {
                syn::Stmt::Local(local) => &local.attrs,
                syn::Stmt::Macro(mac) => &mac.attrs,
                syn::Stmt::Expr(expression, _) => expression_attributes(expression),
                syn::Stmt::Item(_) => &[],
            };
            let gated = cfg_test(attributes);
            self.test_depth += usize::from(gated);
            self.visit_stmt(statement);
            self.test_depth -= usize::from(gated);
        }
    }

    fn visit_expr_field(&mut self, field: &'ast syn::ExprField) {
        if let syn::Member::Named(name) = &field.member {
            if name == "processed_activity_hook" {
                self.hook_reads += 1;
                self.gated_hook_reads += usize::from(self.test_depth > 0);
            }
        }
        syn::visit::visit_expr_field(self, field);
    }
}

#[test]
fn seam_census_of_the_workspace() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let (sites, production, skipped) = workspace_census(workspace);
    println!("{}", render(&sites, production, skipped));
    assert!(
        sites.iter().any(|site| site.seam == Seam::Pause),
        "the census reads the real tree"
    );
    let migrated: Vec<&Site> = sites
        .iter()
        .filter(|site| {
            site.file.ends_with("transcode/producer/attempt_child.rs")
                || site.owner.starts_with("AttemptChild")
                || site.owner.starts_with("RollingRetirementSettlement")
                || site.owner.starts_with("DecodeFactSource")
                || [
                    "Encoding",
                    "RollingFlowSync",
                    "TerminalCleanup",
                    "HeadChildOwner",
                    "VodServingAdmission",
                    "RollingControlHandle",
                    "RollingActorRuntime",
                    "RollingDecisionTransport",
                    "RollingActorExitFence",
                    "RollingProducerIngress",
                    "RollingProducerIngressState",
                    "StartedSessionCleanup",
                    "StartedSessionGuard",
                    "Rendition",
                    "spawn_driver",
                    "Shared",
                    "VodServe::control_with_terminal",
                    "VodServe::spawn_terminal_cleanup",
                    "VodServe::blocked_wait",
                    "Session",
                    "session_info",
                    "ensure_retention_cleanup",
                    "own_rolling_retirement",
                    "spawn_retired_presentation_cleanup_owner",
                    "spawn_rolling_scratch_cleanup_owner",
                    "begin_first_media_publication_handoff_before",
                    "RollingTerminalAdmission",
                    "TranscodeManager::finish_hls_session_control",
                    "TranscodeManager::hls_session_control_with_terminal",
                    "TranscodeManager::ensure_flow_worker",
                    "TranscodeManager::commit_resolved_media_before",
                    "TranscodeManager::publish_artifact_qualification",
                    "TranscodeManager::resolve_movie_plan_with_facts",
                    "TranscodeManager::resolve_held_movie_plan",
                    "TranscodeManager::ensure_offline",
                    "TranscodeManager::produce_normalized",
                    "TranscodeManager::produce_offline_candidate",
                    "TranscodeManager::authorize_response_publication",
                    "complete_subtitle_playlist_response",
                ]
                .iter()
                .any(|owner| site.owner == *owner || site.owner.starts_with(&format!("{owner}::")))
                || (site.owner.starts_with("RollingControlActor") && site.seam != Seam::Arm)
        })
        .collect();
    assert!(
        migrated.is_empty(),
        "M8-migrated owners keep no test-only seams: {migrated:?}"
    );
    // The HLS route group (D-M8-J) keeps no test-only site at all: none in
    // the parent `http/hls.rs` and none under `http/hls/`. #581 took the
    // last one, `subtitle_playlist.rs`'s `TranscodeManager` pause.
    let routes: Vec<&Site> = sites
        .iter()
        .filter(|site| http_hls_route_file(&site.file))
        .collect();
    assert!(
        routes.is_empty(),
        "the HLS route group keeps no test-only site: {routes:?}"
    );
    // The manager keeps six normalized-catalog omission records, the
    // Source Activity record, the split planner's count, the shared copy's
    // post-admission pause, and two Chrome split startup faults. The
    // task-local faults are reachable only in Linux test builds and exercise
    // the real scratch binding and producer launch failure paths.
    // Pin exact files, owners, classes and multiplicity for these sites.
    // The test-build decoder fallback remains deleted; its test names the
    // decoder through `with_decoders`.
    let manager: Vec<&Site> = sites
        .iter()
        .filter(|site| transcode_manager_site(&site.owner))
        .collect();
    let expected_catalog_record = Site {
        file: "crates/plurxd-media-core/src/transcode/manager/candidates.rs".to_owned(),
        owner: "TranscodeManager::quality_catalog_from_snapshot_with_probe_policy".to_owned(),
        seam: Seam::Record,
    };
    let expected_record = Site {
        file: "crates/plurxd-media-core/src/transcode/source_actor.rs".to_owned(),
        owner: "TranscodeManager::prepare_source_encoded_recipe".to_owned(),
        seam: Seam::Record,
    };
    // The split planner's task-local count lets the unindexed split-start
    // regression prove soundtrack planning waits for the video index;
    // planning leaves no other trace a test could observe.
    let expected_split_plan_count = Site {
        file: "crates/plurxd-media-core/src/transcode/manager/create.rs".to_owned(),
        owner: "TranscodeManager::prepare_vod_split_soundtracks".to_owned(),
        seam: Seam::Plumbing,
    };
    let expected_copy_admission_pause = Site {
        file: "crates/plurxd-media-core/src/transcode/source_actor/growing.rs".to_owned(),
        owner: "TranscodeManager::prepare_source_growing".to_owned(),
        seam: Seam::Record,
    };
    let expected_browser_start_fault = Site {
        file: "crates/plurxd-media-core/src/transcode/manager/start.rs".to_owned(),
        owner: "TranscodeManager::start_copy_with_audio_offset".to_owned(),
        seam: Seam::Fault,
    };
    assert_eq!(
        manager,
        [
            &expected_catalog_record,
            &expected_catalog_record,
            &expected_catalog_record,
            &expected_catalog_record,
            &expected_catalog_record,
            &expected_catalog_record,
            &expected_split_plan_count,
            &expected_browser_start_fault,
            &expected_browser_start_fault,
            &expected_copy_admission_pause,
            &expected_record,
        ],
        "manager seams match the reviewed records and Chrome split startup faults: {manager:?}"
    );
    let source_actor = std::fs::read_to_string(workspace.join(&expected_record.file))
        .expect("Source actor source");
    let syntax = syn::parse_file(&source_actor).expect("Source actor parses");
    let mut hook_guard = SourceActivityHookGuard::default();
    hook_guard.visit_file(&syntax);
    assert_eq!(
        (
            hook_guard.methods,
            hook_guard.hook_reads,
            hook_guard.gated_hook_reads,
        ),
        (1, 1, 1),
        "the Source Activity observation must remain in its cfg(test) block"
    );
    // The control actor keeps only the arms that apply the six test-driver
    // commands (`RollingControlCommand`'s test-only variants), which no
    // production sender builds.
    let actor_arms: Vec<&Site> = sites
        .iter()
        .filter(|site| site.owner.starts_with("RollingControlActor"))
        .collect();
    assert_eq!(
        actor_arms.len(),
        6,
        "the control actor's test-only sites are its six test-command arms: {actor_arms:?}"
    );
}
