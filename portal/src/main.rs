//! signtools-portal: Apple ID login and developer-portal provisioning for SignTools.
//!
//! A thin CLI over Impactor's `plume_core` (Apple's GSA/SRP login with 2FA, anisette, and the Xcode
//! developer services API). SignTools' web service runs it as a subprocess; every command prints JSON.
//!
//!   login                       interactive over stdin/stdout, one JSON object per line:
//!                               in  {"email": "...", "password": "..."}
//!                               out {"event": "2fa", "method": "device"|"sms", "phones": [...]}
//!                               in  {"code": "123456"} or {"sms": <phone id>}
//!                               out {"event": "done", "email": "...", "teams": [...]} | {"event": "error", ...}
//!   accounts                    saved accounts
//!   logout  --email E
//!   teams   --email E           teams of an account (an Apple ID can be in several, e.g. individual + organization)
//!   cert    --email E --team T --out identity.pem [--allow-reset]
//!                               reuse or create an "Apple Development" certificate whose private key is kept
//!                               in the data dir (like Impactor); with --allow-reset, revoke an old certificate
//!                               when the team has no room for a new one (Impactor asks before doing that)
//!   provision --email E --team T --bundle-id B --name N --entitlements ents.plist --out profile.mobileprovision
//!                               ensure an explicit App ID, enable the capabilities the app's entitlements ask
//!                               for (e.g. Increased Memory Limit), download its team provisioning profile
//!
//! Errors: {"ok": false, "error": "...", "code": <Apple result code, if any>,
//!          "session_expired": bool, "team_missing": bool} and exit code 1.
//! Like Impactor, every command that needs the account first checks the saved session by listing the
//! teams; "session_expired" means Apple rejected it (log in again), not a network or anisette problem.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use clap::{Parser, Subcommand};
use plume_core::auth::{Account, TwoFactorAction, TwoFactorMethod, TwoFactorRequest};
use plume_core::developer::DeveloperSession;
use plume_core::{AnisetteConfiguration, CertificateIdentity};
use plume_store::AccountStore;
use serde::Deserialize;
use serde_json::{Value, json};

/// Machine name of the certificates this tool creates (Impactor uses "AltStore").
const MACHINE_NAME: &str = "SignTools";

/// The saved session was rejected by Apple: the user has to log in again.
#[derive(Debug)]
struct SessionExpired(String);

impl std::fmt::Display for SessionExpired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Apple ID session expired or missing, log in again ({})", self.0)
    }
}
impl std::error::Error for SessionExpired {}

/// The team is no longer one of the account's teams.
#[derive(Debug)]
struct TeamMissing(String);

impl std::fmt::Display for TeamMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "team {} is no longer available for this Apple ID", self.0)
    }
}
impl std::error::Error for TeamMissing {}

/// Whether restoring a session failed because Apple rejected it (an answer from the developer
/// services that is an error or not even a plist, e.g. a login page), as opposed to the request
/// not getting through (network, anisette).
fn is_session_rejection(e: &plume_core::Error) -> bool {
    match e {
        plume_core::Error::DeveloperApi { .. } | plume_core::Error::Plist(_) => true,
        plume_core::Error::GeneralHttpError { status, .. } => matches!(status, 401 | 403),
        _ => false,
    }
}

#[derive(Parser)]
#[command(name = "signtools-portal", version, about)]
struct Cli {
    /// Directory for saved accounts, certificate keys and anisette state
    #[arg(long, env = "PORTAL_DATA", default_value = "portal-data")]
    data: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Login,
    Accounts,
    Logout {
        #[arg(long)]
        email: String,
    },
    Teams {
        #[arg(long)]
        email: String,
    },
    Cert {
        #[arg(long)]
        email: String,
        #[arg(long)]
        team: String,
        /// PEM file with the private key and the certificate (for signing)
        #[arg(long)]
        out: Option<PathBuf>,
        /// PKCS#12 file without a password (for exporting)
        #[arg(long)]
        p12: Option<PathBuf>,
        #[arg(long)]
        allow_reset: bool,
    },
    Provision {
        #[arg(long)]
        email: String,
        #[arg(long)]
        team: String,
        #[arg(long)]
        bundle_id: String,
        #[arg(long)]
        name: String,
        /// plist with the entitlements the app requests; matching capabilities get enabled
        #[arg(long)]
        entitlements: Option<PathBuf>,
        #[arg(long)]
        out: PathBuf,
    },
}

fn emit(value: Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

fn read_json_line<T: for<'de> Deserialize<'de>>() -> Result<T> {
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line)? == 0 {
        return Err(anyhow!("stdin closed"));
    }
    serde_json::from_str(line.trim()).context("invalid JSON on stdin")
}

fn anisette(data: &Path) -> AnisetteConfiguration {
    AnisetteConfiguration::default().set_configuration_path(data.join("anisette"))
}

async fn store(data: &Path) -> Result<AccountStore> {
    Ok(AccountStore::load(&Some(data.join("accounts.json"))).await?)
}

async fn session(data: &Path, email: &str) -> Result<DeveloperSession> {
    let store = store(data).await?;
    let account = store
        .get_account(email)
        .ok_or_else(|| anyhow!(SessionExpired(format!("no saved session for {email}"))))?;
    // DeveloperSession::new tests the session by listing the teams, like Impactor does before signing
    DeveloperSession::new(account.adsid().clone(), account.xcode_gs_token().clone(), anisette(data))
        .await
        .map_err(|e| {
            if is_session_rejection(&e) {
                anyhow!(SessionExpired(e.to_string()))
            } else {
                anyhow!(e).context("restore session")
            }
        })
}

/// Impactor also checks that the stored team is still one of the account's teams.
async fn ensure_team(session: &DeveloperSession, team: &str) -> Result<()> {
    let teams = session.qh_list_teams().await?.teams;
    if teams.iter().any(|t| t.team_id == team) {
        Ok(())
    } else {
        Err(anyhow!(TeamMissing(team.to_string())))
    }
}

async fn teams_json(session: &DeveloperSession) -> Result<Value> {
    let teams = session.qh_list_teams().await?.teams;
    Ok(Value::Array(
        teams
            .into_iter()
            .map(|t| json!({"id": t.team_id, "name": t.name, "type": t._type, "status": t.status}))
            .collect(),
    ))
}

#[derive(Deserialize)]
struct Credentials {
    email: String,
    password: String,
}

#[derive(Deserialize)]
struct TwoFactorReply {
    code: Option<String>,
    sms: Option<u32>,
}

const GSA_ATTEMPTS: u32 = 5;

async fn login(data: &Path) -> Result<Value> {
    let creds: Credentials = read_json_line()?;
    let (email, password) = (creds.email.trim().to_string(), creds.password);

    let tfa = |req: TwoFactorRequest| -> std::result::Result<TwoFactorAction, String> {
        emit(json!({
            "event": "2fa",
            "method": match req.method { TwoFactorMethod::Device => "device", TwoFactorMethod::Sms => "sms" },
            "phones": req.trusted_phone_numbers.iter()
                .map(|p| json!({"id": p.id, "last_two_digits": p.last_two_digits}))
                .collect::<Vec<_>>(),
        }));
        let reply: TwoFactorReply = read_json_line().map_err(|e| e.to_string())?;
        if let Some(id) = reply.sms {
            return Ok(TwoFactorAction::SendSms(id));
        }
        Ok(TwoFactorAction::SubmitCode(reply.code.unwrap_or_default().trim().to_string()))
    };
    let credentials = || -> std::result::Result<(String, String), String> { Ok((email.clone(), password.clone())) };

    // Apple's GSA edge answers a share of requests with an HTML 503 at random (~10-20% in Dec 2026),
    // and a login with 2FA makes about seven of them. Start over on such an error: a code that was
    // already accepted is not asked for again.
    let mut attempt = 1;
    let account = loop {
        match Account::login(&credentials, &tfa, anisette(data)).await {
            Err(plume_core::Error::GeneralHttpError { status, url }) if status >= 500 && attempt < GSA_ATTEMPTS => {
                eprintln!("login attempt {attempt}: HTTP {status} from {url}, retrying");
                tokio::time::sleep(std::time::Duration::from_secs(2 * attempt as u64)).await;
                attempt += 1;
            }
            result => break result?,
        }
    };
    let mut store = store(data).await?;
    store.accounts_add_from_session(email.clone(), account).await?;

    let session = session(data, &email).await?;
    Ok(json!({"event": "done", "ok": true, "email": email, "teams": teams_json(&session).await?}))
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

async fn cert(
    data: &Path,
    email: &str,
    team: &String,
    out: Option<&Path>,
    p12: Option<&Path>,
    allow_reset: bool,
) -> Result<Value> {
    let session = session(data, email).await?;
    ensure_team(&session, team).await?;
    let mut reset_requested = false;
    let mut on_reset = || {
        reset_requested = true;
        allow_reset
    };
    let identity = CertificateIdentity::new_with_session(
        &session,
        data.to_path_buf(),
        Some(MACHINE_NAME.to_string()),
        team,
        true,
        Some(&mut on_reset),
    )
    .await
    .map_err(|e| {
        if reset_requested && !allow_reset {
            anyhow!(
                "the team has no room for another development certificate; allow revoking an old one \
                 (\"allow certificate reset\") or revoke one yourself in the developer portal"
            )
        } else {
            anyhow!(e)
        }
    })?;
    let cert = identity.cert.as_ref().ok_or_else(|| anyhow!("no certificate returned"))?;
    if let Some(out) = out {
        let cert_pem = cert.encode_pem();
        // plume_core keeps the private key at <data>/keys/<team>/key.pem
        let key_pem =
            std::fs::read_to_string(data.join("keys").join(team).join("key.pem")).context("read private key")?;
        write_private(out, format!("{}\n{}", key_pem.trim_end(), cert_pem).as_bytes())?;
    }
    if let Some(p12) = p12 {
        // created with is_export = true: no password
        let bytes = identity.p12_data.as_ref().ok_or_else(|| anyhow!("could not create the PKCS#12 file"))?;
        write_private(p12, bytes)?;
    }
    let name = cert
        .subject_common_name()
        .unwrap_or_default();
    Ok(json!({"ok": true, "new": identity.new, "serial": identity.serial_number, "name": name}))
}

async fn provision(
    data: &Path,
    email: &str,
    team: &String,
    bundle_id: &String,
    name: &String,
    entitlements: Option<&Path>,
    out: &Path,
) -> Result<Value> {
    let session = session(data, email).await?;
    let app_id = session.qh_ensure_app_id(team, name, bundle_id).await?;

    let mut warnings = Vec::new();
    if let Some(path) = entitlements {
        let ents: plist::Dictionary = plist::from_file(path).context("read entitlements")?;
        if !ents.is_empty() {
            if let Err(e) = session.v1_request_capabilities_for_entitlements(team, bundle_id, &ents).await {
                // keep going: the profile simply won't grant what could not be enabled
                warnings.push(format!("enabling capabilities failed: {e}"));
            }
        }
    }

    let profile = session.qh_get_profile(team, &app_id.app_id_id).await?;
    let bytes: Vec<u8> = profile.provisioning_profile.encoded_profile.into();
    std::fs::write(out, bytes)?;
    Ok(json!({"ok": true, "app_id_id": app_id.app_id_id, "identifier": app_id.identifier, "warnings": warnings}))
}

async fn run(cli: Cli) -> Result<Value> {
    std::fs::create_dir_all(&cli.data)?;
    let data = cli.data.as_path();
    match cli.command {
        Command::Login => login(data).await,
        Command::Accounts => {
            let store = store(data).await?;
            let accounts: Vec<Value> = store
                .accounts()
                .values()
                .map(|a| json!({"email": a.email(), "first_name": a.first_name()}))
                .collect();
            Ok(json!({"ok": true, "accounts": accounts}))
        }
        Command::Logout { email } => {
            let mut store = store(data).await?;
            store.accounts_remove(&email).await?;
            Ok(json!({"ok": true}))
        }
        Command::Teams { email } => {
            let session = session(data, &email).await?;
            Ok(json!({"ok": true, "teams": teams_json(&session).await?}))
        }
        Command::Cert { email, team, out, p12, allow_reset } => {
            cert(data, &email, &team, out.as_deref(), p12.as_deref(), allow_reset).await
        }
        Command::Provision { email, team, bundle_id, name, entitlements, out } => {
            provision(data, &email, &team, &bundle_id, &name, entitlements.as_deref(), &out).await
        }
    }
}

fn error_json(err: &anyhow::Error) -> Value {
    let code = err.chain().find_map(|e| match e.downcast_ref::<plume_core::Error>() {
        Some(plume_core::Error::DeveloperApi { result_code, .. }) => Some(*result_code),
        _ => None,
    });
    let session_expired = err.chain().any(|e| e.downcast_ref::<SessionExpired>().is_some());
    let team_missing = err.chain().any(|e| e.downcast_ref::<TeamMissing>().is_some());
    json!({
        "ok": false, "event": "error", "error": format!("{err:#}"), "code": code,
        "session_expired": session_expired, "team_missing": team_missing,
    })
}

#[tokio::main]
async fn main() {
    // logs go to stderr, JSON results to stdout
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
        .target(env_logger::Target::Stderr)
        .init();
    let _ = rustls::crypto::ring::default_provider().install_default();
    let cli = Cli::parse();
    match run(cli).await {
        Ok(v) => emit(v),
        Err(e) => {
            emit(error_json(&e));
            std::process::exit(1);
        }
    }
}
