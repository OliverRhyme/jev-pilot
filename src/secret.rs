//! Secrets a run types without anyone driving it seeing them.
//!
//! An agent asks for a password, a PIN or a one-time code by reference —
//! `secret:<name>` — wherever it would otherwise give the words, and the run
//! looks the value up at the moment it types. The value is held in a
//! [`SecretValue`], which zeroes its memory when dropped and prints as nothing,
//! and wherever the run says what it did it says [`Name::shown`] instead:
//! `‹secret:<name>›`.
//!
//! Values come from a [`Store`] — the macOS Keychain, in the program — and,
//! failing that, from a provider: a command registered under the same name
//! whose output is the value, for codes that only exist once someone has sent
//! them. The store is a trait so tests can use [`MemoryStore`].

use core::fmt;
use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zeroize::Zeroizing;

/// What a reference starts with.
pub const PREFIX: &str = "secret:";

/// The Keychain service every secret is filed under; the account is its name.
pub const SERVICE: &str = "jev-pilot";

/// How long a provider may take before it is stopped.
pub const PROVIDER_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a generated password is unless told otherwise.
pub const DEFAULT_LENGTH: usize = 20;

/// The name a secret is filed under.
///
/// Lower-case letters, digits, '.', '_', '-' and '/' for grouping, so a name
/// reads as a path (`dbp/ana-cruz/bank-password`) and never needs quoting.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name(Box<str>);

impl Name {
    /// The longest name allowed.
    pub const MAX_LEN: usize = 128;

    /// Check a name.
    ///
    /// # Errors
    /// Returns [`NameError`] for an empty or overlong name, one with a
    /// character outside the set, or one whose path has an empty, "." or ".."
    /// part.
    pub fn new(raw: &str) -> Result<Self, NameError> {
        let allowed = |c: char| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-' | '/')
        };
        if raw.is_empty()
            || raw.len() > Self::MAX_LEN
            || !raw.chars().all(allowed)
            || raw.split('/').any(|part| matches!(part, "" | "." | ".."))
        {
            return Err(NameError);
        }
        Ok(Self(raw.into()))
    }

    /// The name itself.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// How a run speaks of this secret wherever it would show the value.
    #[must_use]
    pub fn shown(&self) -> String {
        format!("\u{2039}{PREFIX}{}\u{203a}", self.0)
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A name that is not one.
///
/// Says what a name may be and never repeats what was given: a reference
/// mistyped as `secret:<the password itself>` must not end up in a log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameError;

impl fmt::Display for NameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a secret name is 1 to {} characters of a-z, 0-9, '.', '_', '-' and '/', \
             with no empty, '.' or '..' part between slashes",
            Name::MAX_LEN
        )
    }
}

impl core::error::Error for NameError {}

/// What a value to be typed turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Typed<'a> {
    /// Words to type as they are.
    Literal(std::borrow::Cow<'a, str>),
    /// A secret to look up when typing.
    Secret(Name),
}

/// Read a value to be typed: `secret:<name>` is a reference, `secret::…` is
/// the words `secret:…`, and anything else is the words themselves.
///
/// # Errors
/// Returns [`NameError`] for a reference whose name is not a valid one.
pub fn parse(value: &str) -> Result<Typed<'_>, NameError> {
    match value.strip_prefix(PREFIX) {
        None => Ok(Typed::Literal(value.into())),
        Some(rest) => match rest.strip_prefix(':') {
            Some(words) => Ok(Typed::Literal(format!("{PREFIX}{words}").into())),
            None => Name::new(rest).map(Typed::Secret),
        },
    }
}

/// The secret a value refers to, when it is a well-formed reference.
#[must_use]
pub fn reference(value: &str) -> Option<Name> {
    match parse(value) {
        Ok(Typed::Secret(name)) => Some(name),
        _ => None,
    }
}

/// A secret's value.
///
/// Zeroed when dropped, redacted in `Debug`, with no `Display` and no
/// `Serialize`; read it with [`SecretValue::expose`] at the moment of use.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretValue(Zeroizing<String>);

impl SecretValue {
    /// Hold a value.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    /// Borrow the value. Every call is a place it leaves this type.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// How many characters it has, which a password field's dots can be
    /// checked against.
    #[must_use]
    pub fn chars(&self) -> usize {
        self.0.chars().count()
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretValue(<redacted>)")
    }
}

/// Text with every occurrence of a value replaced by the reference to it.
///
/// For what a device says about a field it typed into, which may repeat the
/// field's contents.
#[must_use]
pub fn redact(text: &str, value: &SecretValue, name: &Name) -> String {
    if value.expose().is_empty() {
        return text.to_owned();
    }
    text.replace(value.expose(), &name.shown())
}

/// Where secrets are kept.
pub trait Store {
    /// The value filed under this name, if there is one.
    ///
    /// # Errors
    /// Returns [`StoreError`] when the store cannot be read.
    fn get(&self, name: &Name) -> Result<Option<SecretValue>, StoreError>;

    /// File a value under this name, replacing any there.
    ///
    /// # Errors
    /// Returns [`StoreError`] when the store cannot be written.
    fn set(&self, name: &Name, value: &SecretValue) -> Result<(), StoreError>;

    /// Remove the value filed under this name; `false` when there was none.
    ///
    /// # Errors
    /// Returns [`StoreError`] when the store cannot be written.
    fn remove(&self, name: &Name) -> Result<bool, StoreError>;

    /// Every name with a value filed under it.
    ///
    /// # Errors
    /// Returns [`StoreError`] when the store cannot be read.
    fn names(&self) -> Result<Vec<Name>, StoreError>;
}

/// The names in a store that start with `prefix`, sorted.
///
/// # Errors
/// Returns [`StoreError`] when the store cannot be read.
pub fn listed(store: &dyn Store, prefix: &str) -> Result<Vec<Name>, StoreError> {
    let mut names: Vec<Name> = store
        .names()?
        .into_iter()
        .filter(|name| name.as_str().starts_with(prefix))
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}

/// A store in memory, for tests and for anything that must not touch the
/// Keychain.
#[derive(Debug, Default)]
pub struct MemoryStore {
    items: std::sync::Mutex<BTreeMap<Name, SecretValue>>,
}

impl MemoryStore {
    fn items(&self) -> std::sync::MutexGuard<'_, BTreeMap<Name, SecretValue>> {
        self.items
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Store for MemoryStore {
    fn get(&self, name: &Name) -> Result<Option<SecretValue>, StoreError> {
        Ok(self.items().get(name).cloned())
    }

    fn set(&self, name: &Name, value: &SecretValue) -> Result<(), StoreError> {
        self.items().insert(name.clone(), value.clone());
        Ok(())
    }

    fn remove(&self, name: &Name) -> Result<bool, StoreError> {
        Ok(self.items().remove(name).is_some())
    }

    fn names(&self) -> Result<Vec<Name>, StoreError> {
        Ok(self.items().keys().cloned().collect())
    }
}

/// The macOS login Keychain.
///
/// Items are generic passwords under the service [`SERVICE`], created through
/// `SecKeychainAddGenericPassword` with the default access, whose access list
/// trusts the program that created the item and nothing else: this jev-pilot
/// reads it without a prompt, and any other program reading it (`security
/// find-generic-password -w`, another tool) makes macOS ask the user first.
///
/// The trusted program is recognised by its code signature. A build that is
/// not signed with a stable identity — a `cargo build`, or an upgrade to a
/// differently signed release — is a different program to the Keychain, and
/// reads would prompt. They are made with user interaction turned off, so such
/// a read fails with [`StoreError::NotTrusted`] instead of leaving a run waiting
/// on a dialog; `jev-pilot secret set <name>` with the new binary files the item
/// again, trusting it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Keychain;

#[cfg(all(target_os = "macos", feature = "keychain"))]
mod keychain {
    use super::{Keychain, Name, SERVICE, SecretValue, Store, StoreError};
    use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
    use security_framework::os::macos::keychain::SecKeychain;
    use security_framework::os::macos::passwords::find_generic_password;

    const NOT_FOUND: i32 = -25300;
    const INTERACTION_NOT_ALLOWED: i32 = -25308;
    const AUTH_FAILED: i32 = -25293;

    fn failed(error: security_framework::base::Error) -> StoreError {
        match error.code() {
            INTERACTION_NOT_ALLOWED | AUTH_FAILED => StoreError::NotTrusted,
            code => StoreError::Keychain {
                code,
                message: error.to_string().into(),
            },
        }
    }

    impl Store for Keychain {
        fn get(&self, name: &Name) -> Result<Option<SecretValue>, StoreError> {
            // A prompt would hold a run, and its MCP caller, until someone
            // found the dialog. Failing says what to do instead.
            let _quiet = SecKeychain::disable_user_interaction().map_err(failed)?;
            match find_generic_password(None, SERVICE, name.as_str()) {
                Ok((password, _item)) => match String::from_utf8(password.as_ref().to_vec()) {
                    Ok(text) => Ok(Some(SecretValue::new(text))),
                    Err(not_text) => {
                        drop(zeroize::Zeroizing::new(not_text.into_bytes()));
                        Err(StoreError::NotText)
                    }
                },
                Err(error) if error.code() == NOT_FOUND => Ok(None),
                Err(error) => Err(failed(error)),
            }
        }

        fn set(&self, name: &Name, value: &SecretValue) -> Result<(), StoreError> {
            // Removed and added rather than updated: an update keeps the old
            // access list, and filing it again is how a rebuilt binary is
            // trusted.
            self.remove(name)?;
            SecKeychain::default()
                .and_then(|keychain| {
                    keychain.add_generic_password(SERVICE, name.as_str(), value.expose().as_bytes())
                })
                .map_err(failed)
        }

        fn remove(&self, name: &Name) -> Result<bool, StoreError> {
            // Finding an item for its reference reads its value, which another
            // build would be asked about; deleting needs no read.
            let found = ItemSearchOptions::new()
                .class(ItemClass::generic_password())
                .service(SERVICE)
                .account(name.as_str())
                .load_refs(true)
                .limit(Limit::All)
                .search();
            let results = match found {
                Ok(results) => results,
                Err(error) if error.code() == NOT_FOUND => return Ok(false),
                Err(error) => return Err(failed(error)),
            };
            let mut removed = false;
            for result in results {
                if let security_framework::item::SearchResult::Ref(
                    security_framework::item::Reference::KeychainItem(item),
                ) = result
                {
                    item.delete();
                    removed = true;
                }
            }
            Ok(removed)
        }

        fn names(&self) -> Result<Vec<Name>, StoreError> {
            // Attributes only: listing never reads a value, so it never asks.
            let found = ItemSearchOptions::new()
                .class(ItemClass::generic_password())
                .service(SERVICE)
                .load_attributes(true)
                .limit(Limit::All)
                .search();
            let results = match found {
                Ok(results) => results,
                Err(error) if error.code() == NOT_FOUND => return Ok(Vec::new()),
                Err(error) => return Err(failed(error)),
            };
            Ok(results
                .iter()
                .filter_map(security_framework::item::SearchResult::simplify_dict)
                .filter_map(|attributes| attributes.get("acct").cloned())
                .filter_map(|account| Name::new(&account).ok())
                .collect())
        }
    }
}

#[cfg(not(all(target_os = "macos", feature = "keychain")))]
impl Store for Keychain {
    fn get(&self, _name: &Name) -> Result<Option<SecretValue>, StoreError> {
        Err(StoreError::Unsupported)
    }

    fn set(&self, _name: &Name, _value: &SecretValue) -> Result<(), StoreError> {
        Err(StoreError::Unsupported)
    }

    fn remove(&self, _name: &Name) -> Result<bool, StoreError> {
        Err(StoreError::Unsupported)
    }

    fn names(&self) -> Result<Vec<Name>, StoreError> {
        Err(StoreError::Unsupported)
    }
}

/// The store could not be used. Never carries a value.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum StoreError {
    /// There is no store on this system yet.
    Unsupported,
    /// The Keychain would have had to ask the user: the item does not trust
    /// this binary, or the keychain is locked.
    NotTrusted,
    /// The value is not text.
    NotText,
    /// The Keychain refused, with its own reason.
    Keychain {
        /// Its status code.
        code: i32,
        /// What it said the code means.
        message: Box<str>,
    },
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => f.write_str(
                "secrets are kept in the macOS Keychain, and this system has none jev-pilot \
                 can use yet (a provider still works: jev-pilot secret provider set)",
            ),
            Self::NotTrusted => f.write_str(
                "the Keychain would have to ask before this jev-pilot may read it: the item \
                 trusts another build of jev-pilot, or the keychain is locked. Run \
                 `jev-pilot secret set <name>` (or `generate --replace`) with this binary to \
                 file it again",
            ),
            Self::NotText => f.write_str("the Keychain item does not hold text"),
            Self::Keychain { code, message } => write!(f, "the Keychain said: {message} ({code})"),
        }
    }
}

impl core::error::Error for StoreError {}

/// Commands that produce a secret when it is needed, by name.
///
/// Kept in jev-pilot's own configuration, `providers.json`, never in the
/// Keychain: a provider is how to get a value, not a value.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Providers {
    #[serde(default)]
    providers: BTreeMap<String, Vec<String>>,
}

impl Providers {
    /// Where the providers are kept: `$JEV_PILOT_CONFIG_DIR`, else
    /// `~/Library/Application Support/jev-pilot` on macOS and
    /// `$XDG_CONFIG_HOME/jev-pilot` (or `~/.config/jev-pilot`) elsewhere.
    #[must_use]
    pub fn default_path() -> Option<PathBuf> {
        let dir = if let Some(dir) = std::env::var_os("JEV_PILOT_CONFIG_DIR") {
            PathBuf::from(dir)
        } else if cfg!(target_os = "macos") {
            std::env::home_dir()?.join("Library/Application Support/jev-pilot")
        } else if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|x| !x.is_empty()) {
            PathBuf::from(xdg).join("jev-pilot")
        } else {
            std::env::home_dir()?.join(".config/jev-pilot")
        };
        Some(dir.join("providers.json"))
    }

    /// Read the providers; a file that is not there holds none.
    ///
    /// # Errors
    /// Returns the error from reading or parsing a file that is there.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw).map_err(std::io::Error::other),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    /// Write the providers, readable by the owner alone.
    ///
    /// # Errors
    /// Returns the error from making the folder or writing the file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let raw = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let partial = path.with_extension("json.partial");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        std::io::Write::write_all(&mut options.open(&partial)?, raw.as_bytes())?;
        std::fs::rename(partial, path)
    }

    /// Register a command under a name, replacing any there.
    pub fn set(&mut self, name: &Name, command: Vec<String>) {
        self.providers.insert(name.as_str().to_owned(), command);
    }

    /// Forget the command under a name; `false` when there was none.
    pub fn remove(&mut self, name: &Name) -> bool {
        self.providers.remove(name.as_str()).is_some()
    }

    /// The command registered under a name.
    #[must_use]
    pub fn command(&self, name: &Name) -> Option<&[String]> {
        self.providers.get(name.as_str()).map(Vec::as_slice)
    }

    /// The names with a command, starting with `prefix`, sorted.
    #[must_use]
    pub fn names(&self, prefix: &str) -> Vec<Name> {
        self.providers
            .keys()
            .filter(|name| name.starts_with(prefix))
            .filter_map(|name| Name::new(name).ok())
            .collect()
    }
}

/// Looks a secret up at the moment it is typed.
pub trait Resolve {
    /// The value of this secret.
    ///
    /// # Errors
    /// Returns [`ResolveError`], naming the reference, when nothing has it or
    /// what should have it failed.
    fn resolve(&self, name: &Name) -> Result<SecretValue, ResolveError>;
}

/// The store first, then a provider of the same name.
#[derive(Debug)]
pub struct Resolver<S> {
    store: S,
    providers: Providers,
    timeout: Duration,
}

impl<S: Store> Resolver<S> {
    /// Look in `store`, then run what `providers` registers.
    pub const fn new(store: S, providers: Providers) -> Self {
        Self {
            store,
            providers,
            timeout: PROVIDER_TIMEOUT,
        }
    }

    /// Stop a provider that runs longer than this.
    #[must_use]
    pub const fn timing_out_after(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

impl<S: Store> Resolve for Resolver<S> {
    fn resolve(&self, name: &Name) -> Result<SecretValue, ResolveError> {
        match self.store.get(name) {
            Ok(Some(value)) => return Ok(value),
            // No store on this system is the same as nothing in it: a
            // provider still answers.
            Ok(None) | Err(StoreError::Unsupported) => {}
            Err(source) => {
                return Err(ResolveError::Store {
                    name: name.clone(),
                    source,
                });
            }
        }
        let Some(command) = self.providers.command(name) else {
            return Err(ResolveError::Missing { name: name.clone() });
        };
        provide(command, self.timeout).map_err(|failure| ResolveError::Provider {
            name: name.clone(),
            failure,
        })
    }
}

/// Run a provider: no shell, the caller's environment, the home folder as the
/// working directory, nothing on stdin, stderr discarded (it may echo the
/// value), and stdout, trimmed, as the value.
fn provide(command: &[String], timeout: Duration) -> Result<SecretValue, ProviderFailure> {
    let (program, args) = command.split_first().ok_or(ProviderFailure::NoCommand)?;
    let mut child = std::process::Command::new(program);
    child
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    if let Some(home) = std::env::home_dir() {
        child.current_dir(home);
    }
    let mut child = child
        .spawn()
        .map_err(|error| ProviderFailure::Spawn(error.kind()))?;
    let mut stdout = child.stdout.take().ok_or(ProviderFailure::NoOutput)?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Zeroizing::new(Vec::new());
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ProviderFailure::TimedOut(timeout));
            }
            // Polled: the standard library has no wait with a timeout.
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => return Err(ProviderFailure::Spawn(error.kind())),
        }
    };
    let bytes = reader.join().map_err(|_| ProviderFailure::NoOutput)?;
    if !status.success() {
        return Err(ProviderFailure::Exit(status.code()));
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| ProviderFailure::NotText)?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(ProviderFailure::Empty);
    }
    Ok(SecretValue::new(trimmed.to_owned()))
}

/// A secret could not be had. Names the reference, never a value.
#[derive(Debug)]
#[non_exhaustive]
pub enum ResolveError {
    /// Neither the store nor a provider has it.
    Missing {
        /// The secret.
        name: Name,
    },
    /// The store could not be read.
    Store {
        /// The secret.
        name: Name,
        /// Why.
        source: StoreError,
    },
    /// The provider did not produce it.
    Provider {
        /// The secret.
        name: Name,
        /// How it failed.
        failure: ProviderFailure,
    },
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing { name } => write!(
                f,
                "{PREFIX}{name} is not in the Keychain and has no provider: \
                 file it with `jev-pilot secret set {name}`"
            ),
            Self::Store { name, source } => write!(f, "{PREFIX}{name}: {source}"),
            Self::Provider { name, failure } => {
                write!(f, "the provider for {PREFIX}{name} {failure}")
            }
        }
    }
}

impl core::error::Error for ResolveError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Store { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// How a provider failed. What it printed is never kept.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProviderFailure {
    /// It was registered with no command.
    NoCommand,
    /// It could not be started.
    Spawn(std::io::ErrorKind),
    /// Its output could not be read.
    NoOutput,
    /// It exited unsuccessfully, with this code if it had one.
    Exit(Option<i32>),
    /// It ran past the limit and was stopped.
    TimedOut(Duration),
    /// It printed nothing.
    Empty,
    /// What it printed is not text.
    NotText,
}

impl fmt::Display for ProviderFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCommand => f.write_str("has no command"),
            Self::Spawn(kind) => write!(f, "could not be started: {kind}"),
            Self::NoOutput => f.write_str("gave no output that could be read"),
            Self::Exit(Some(code)) => write!(f, "exited with status {code}"),
            Self::Exit(None) => f.write_str("was killed by a signal"),
            Self::TimedOut(after) => write!(
                f,
                "timed out after {}s and was stopped",
                after.as_secs_f32()
            ),
            Self::Empty => f.write_str("printed nothing"),
            Self::NotText => f.write_str("printed something that is not text"),
        }
    }
}

/// What a generated secret looks like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// This many decimal digits, for a PIN.
    Digits(usize),
    /// A password of this many characters, with at least one upper-case
    /// letter, one lower-case letter, one digit and one symbol.
    Length(usize),
    /// A password that meets an app's own rules.
    Ruled(Rules),
}

/// What an app asks of a password.
///
/// The defaults are what a password has when nothing is said: one of each
/// kind, from symbols every keyboard can type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rules {
    /// How many characters it has.
    pub length: usize,
    /// The fewest upper-case letters.
    pub upper: usize,
    /// The fewest lower-case letters.
    pub lower: usize,
    /// The fewest digits.
    pub digits: usize,
    /// The fewest symbols.
    pub special: usize,
    /// The symbols it may have; no other is used.
    pub symbols: Symbols,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            length: DEFAULT_LENGTH,
            upper: 1,
            lower: 1,
            digits: 1,
            special: 1,
            symbols: Symbols::default(),
        }
    }
}

/// A set of symbols a password may use.
///
/// Held as a set, one bit per ASCII character, so a symbol written twice is
/// not picked twice as often.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Symbols(u128);

impl Symbols {
    /// These symbols, or `None` when one of them is not a visible ASCII
    /// character other than a letter or a digit.
    #[must_use]
    pub fn new(symbols: &str) -> Option<Self> {
        symbols
            .bytes()
            .try_fold(0, |set, byte| {
                byte.is_ascii_punctuation().then(|| set | 1 << byte)
            })
            .map(Self)
    }

    /// Each symbol, once.
    fn bytes(self) -> Vec<u8> {
        (0..128).filter(|byte| self.0 & (1 << byte) != 0).collect()
    }
}

/// Ones every keyboard and `adb shell input text` type, and none a shell or a
/// form treats specially.
impl Default for Symbols {
    fn default() -> Self {
        Self(SYMBOLS.iter().fold(0, |set, byte| set | 1 << *byte))
    }
}

impl Shape {
    /// The fewest digits a PIN may have.
    pub const MIN_DIGITS: usize = 4;
    /// The most digits a PIN may have.
    pub const MAX_DIGITS: usize = 12;
    /// The shortest password.
    pub const MIN_LENGTH: usize = 8;
    /// The longest password.
    pub const MAX_LENGTH: usize = 128;
}

/// Symbols a password may use unless told otherwise: ones every keyboard and `adb shell input text`
/// type, and none a shell or a form treats specially.
const SYMBOLS: &[u8] = b"!#%+-.:=?@^_~";
/// Letters, without the ones easily misread for a digit.
const UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
const LOWER: &[u8] = b"abcdefghijkmnpqrstuvwxyz";
const DIGITS: &[u8] = b"0123456789";

/// A random value of this shape, from the operating system's entropy source.
///
/// # Errors
/// Returns [`GenerateError`] for a size outside the shape's limits, for rules
/// no password can meet, or when the system gives no randomness.
pub fn generate(shape: Shape) -> Result<SecretValue, GenerateError> {
    let rules = match shape {
        Shape::Digits(n) => {
            if !(Shape::MIN_DIGITS..=Shape::MAX_DIGITS).contains(&n) {
                return Err(GenerateError::Size(shape));
            }
            let mut chars = Zeroizing::new(Vec::with_capacity(n));
            for _ in 0..n {
                chars.push(pick(DIGITS)?);
            }
            return Ok(written(&chars));
        }
        Shape::Length(length) => Rules {
            length,
            ..Rules::default()
        },
        Shape::Ruled(rules) => rules,
    };
    let length = rules.length;
    if !(Shape::MIN_LENGTH..=Shape::MAX_LENGTH).contains(&length) {
        return Err(GenerateError::Size(shape));
    }
    let symbols = rules.symbols.bytes();
    if rules.special > 0 && symbols.is_empty() {
        return Err(GenerateError::NoSymbols);
    }
    let classes = [
        (UPPER, rules.upper),
        (LOWER, rules.lower),
        (DIGITS, rules.digits),
        (&symbols, rules.special),
    ];
    let required = classes
        .iter()
        .fold(0_usize, |sum, (_, least)| sum.saturating_add(*least));
    if required > length {
        return Err(GenerateError::Crowded { required, length });
    }
    let mut chars = Zeroizing::new(Vec::with_capacity(length));
    for (class, least) in classes {
        for _ in 0..least {
            chars.push(pick(class)?);
        }
    }
    let all = classes.map(|(class, _)| class).concat();
    while chars.len() < length {
        chars.push(pick(&all)?);
    }
    // The required characters are moved to random places.
    for at in (1..chars.len()).rev() {
        let other = below(at + 1)?;
        chars.swap(at, other);
    }
    Ok(written(&chars))
}

/// ASCII characters as a secret's value.
fn written(chars: &[u8]) -> SecretValue {
    SecretValue::new(chars.iter().copied().map(char::from).collect())
}

/// One byte of a set, chosen uniformly.
fn pick(set: &[u8]) -> Result<u8, GenerateError> {
    Ok(set[below(set.len())?])
}

/// A uniform number below `n` (at most 256), by rejection.
fn below(n: usize) -> Result<usize, GenerateError> {
    let n = u16::try_from(n).map_err(|_| GenerateError::Entropy)?;
    let limit = 256 - (256 % n);
    loop {
        let mut byte = [0_u8; 1];
        getrandom::fill(&mut byte).map_err(|_| GenerateError::Entropy)?;
        if u16::from(byte[0]) < limit {
            return Ok(usize::from(u16::from(byte[0]) % n));
        }
    }
}

/// A value could not be generated.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum GenerateError {
    /// The size is outside what the shape allows.
    Size(Shape),
    /// The rules ask for more characters than the password has.
    Crowded {
        /// How many the rules ask for.
        required: usize,
        /// How many the password has.
        length: usize,
    },
    /// The rules ask for a symbol and allow none.
    NoSymbols,
    /// The system gave no randomness.
    Entropy,
}

impl fmt::Display for GenerateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Size(Shape::Digits(_)) => write!(
                f,
                "a PIN is {} to {} digits",
                Shape::MIN_DIGITS,
                Shape::MAX_DIGITS
            ),
            Self::Crowded { required, length } => write!(
                f,
                "the rules ask for at least {required} characters, and the password has {length}"
            ),
            Self::NoSymbols => {
                f.write_str("the rules ask for a symbol, and there are none to choose from")
            }
            Self::Size(Shape::Length(_) | Shape::Ruled(_)) => write!(
                f,
                "a password is {} to {} characters",
                Shape::MIN_LENGTH,
                Shape::MAX_LENGTH
            ),
            Self::Entropy => f.write_str("the system's entropy source did not answer"),
        }
    }
}

impl core::error::Error for GenerateError {}

/// Typing a secret went wrong. Names the reference, never the value.
#[derive(Debug)]
#[non_exhaustive]
pub enum TypingError {
    /// A reference whose name is not a valid one.
    BadReference(NameError),
    /// The run was given a reference and nothing to look it up in.
    NoStore {
        /// The secret.
        name: Name,
    },
    /// The secret could not be had.
    Unresolved(ResolveError),
    /// It was to go somewhere that is never a password field.
    NotASecretField {
        /// The secret.
        name: Name,
    },
    /// The device failed while typing it. Its own error is not kept, because
    /// it may repeat the text (`adb` puts its arguments in its errors).
    Device {
        /// The secret.
        name: Name,
    },
    /// The field shows a different number of characters than were typed.
    Mismatch {
        /// The secret.
        name: Name,
        /// How many characters it has.
        typed: usize,
        /// How many the field shows.
        shown: usize,
    },
}

impl fmt::Display for TypingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadReference(inner) => write!(f, "a secret reference: {inner}"),
            Self::NoStore { name } => write!(
                f,
                "{PREFIX}{name} was to be typed, and this run has nowhere to look secrets up"
            ),
            Self::Unresolved(inner) => write!(f, "{inner}"),
            Self::NotASecretField { name } => write!(
                f,
                "{PREFIX}{name} was not typed: it was to go somewhere that is not a password, \
                 PIN or one-time-code field"
            ),
            Self::Device { name } => write!(
                f,
                "the device failed while typing {PREFIX}{name}; what it said is not shown, \
                 because it may repeat the value"
            ),
            Self::Mismatch { name, typed, shown } => write!(
                f,
                "after typing {PREFIX}{name} the field shows {shown} characters where the \
                 secret has {typed}: it was not replaced cleanly, so the run stopped"
            ),
        }
    }
}

impl core::error::Error for TypingError {}
