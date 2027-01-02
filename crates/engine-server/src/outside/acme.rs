//! One certificate from an ACME server (RFC 8555), proven over the own HTTPS port alone (TLS-ALPN-01,
//! RFC 8737): no port 80, no access to the DNS of the domain. When to ask is decided by `super`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use instant_acme::{
    Account, AccountCredentials, AuthorizationStatus, ChallengeType, Error, Identifier,
    LetsEncrypt, NewAccount, NewOrder, OrderStatus, Problem, RetryPolicy,
};
use serde::{Deserialize, Serialize};

use super::tls::{Shelf, challenge_cert};

pub struct Order<'a> {
    pub host: &'a str,
    /// `None`: Let's Encrypt.
    pub server: Option<&'a str>,
    pub root: Option<&'a Path>,
    /// Holds the account; only the server may read it.
    pub dir: &'a Path,
    pub shelf: &'a Shelf,
}

/// The account at one ACME server. With its key, so this is a file and never a setting.
#[derive(Serialize, Deserialize)]
struct Kept {
    server: String,
    credentials: AccountCredentials,
}

/// Why there is no certificate: a code for the page.
pub type Failed = &'static str;

fn account_file(dir: &Path) -> PathBuf {
    dir.join("account.json")
}

/// Writes a file only the server can read, whole or not at all.
pub fn write_private(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)?;
    let part = path.with_extension("new");
    let _ = std::fs::remove_file(&part);
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&part)?;
    f.write_all(content)?;
    f.sync_all()?;
    std::fs::rename(&part, path)
}

fn of_problem(p: &Problem) -> Failed {
    let kind = p.r#type.as_deref().unwrap_or_default();
    match kind.rsplit(':').next().unwrap_or_default() {
        "rateLimited" => "acme_limit",
        "dns" => "acme_dns",
        "connection" => "acme_unreachable",
        "tls" | "unauthorized" | "incorrectResponse" => "acme_elsewhere",
        "caa" => "acme_caa",
        _ => "acme_refused",
    }
}

fn of_error(e: &Error) -> Failed {
    // The kind only: the text of the authority names the domain and the address.
    match e {
        Error::Api(p) => {
            tracing::warn!(kind = p.r#type.as_deref().unwrap_or("?"), "no certificate");
            of_problem(p)
        }
        Error::Timeout(_) => "acme_offline",
        Error::Hyper(_) | Error::Other(_) | Error::Http(_) => {
            tracing::warn!("the certificate authority could not be reached");
            "acme_offline"
        }
        _ => {
            tracing::warn!("the answer of the certificate authority could not be used");
            "acme_refused"
        }
    }
}

async fn account(o: &Order<'_>) -> Result<Account, Failed> {
    let server = o.server.unwrap_or(LetsEncrypt::Production.url());
    let builder = || {
        match o.root {
            Some(r) => Account::builder_with_root(r),
            None => Account::builder(),
        }
        .map_err(|e| of_error(&e))
    };
    let kept = std::fs::read(account_file(o.dir))
        .ok()
        .and_then(|b| serde_json::from_slice::<Kept>(&b).ok())
        .filter(|k| k.server == server);
    if let Some(k) = kept {
        return builder()?
            .from_credentials(k.credentials)
            .await
            .map_err(|e| of_error(&e));
    }
    // No mail address: Let's Encrypt sends no mails about certificates any more.
    let new = NewAccount {
        contact: &[],
        terms_of_service_agreed: true,
        only_return_existing: false,
    };
    let (account, credentials) = builder()?
        .create(&new, server.to_owned(), None)
        .await
        .map_err(|e| of_error(&e))?;
    let kept = Kept {
        server: server.to_owned(),
        credentials,
    };
    let bytes = serde_json::to_vec(&kept).map_err(|_| "disk")?;
    write_private(&account_file(o.dir), &bytes).map_err(|_| "disk")?;
    Ok(account)
}

/// Asks for one certificate; `(chain, key)` as PEM.
pub async fn issue(o: &Order<'_>) -> Result<(String, String), Failed> {
    let r = issue_inner(o).await;
    o.shelf.challenge(None);
    r
}

async fn issue_inner(o: &Order<'_>) -> Result<(String, String), Failed> {
    let fail = |e: Error| of_error(&e);
    let account = account(o).await?;
    let names = [Identifier::Dns(o.host.to_owned())];
    let mut order = account
        .new_order(&NewOrder::new(&names))
        .await
        .map_err(fail)?;
    {
        let mut all = order.authorizations();
        while let Some(one) = all.next().await {
            let mut one = one.map_err(fail)?;
            match one.status {
                AuthorizationStatus::Valid => continue,
                AuthorizationStatus::Pending => {}
                _ => return Err("acme_refused"),
            }
            let mut c = one
                .challenge(ChallengeType::TlsAlpn01)
                .ok_or("acme_refused")?;
            let digest = c.key_authorization().digest();
            let shown = challenge_cert(o.host, digest.as_ref()).ok_or("acme_refused")?;
            o.shelf.challenge(Some(shown));
            c.set_ready().await.map_err(fail)?;
        }
    }
    let patient = RetryPolicy::new()
        .initial_delay(Duration::from_secs(1))
        .timeout(Duration::from_secs(90));
    if order.poll_ready(&patient).await.map_err(fail)? != OrderStatus::Ready {
        return Err(why(&mut order).await);
    }
    let key = order.finalize().await.map_err(fail)?;
    let chain = order.poll_certificate(&patient).await.map_err(fail)?;
    Ok((chain, key))
}

/// The authority looked at the domain and was not content: what it found.
async fn why(order: &mut instant_acme::Order) -> Failed {
    let mut all = order.authorizations();
    while let Some(Ok(mut one)) = all.next().await {
        let Ok(state) = one.refresh().await else {
            continue;
        };
        if let Some(p) = state.challenges.iter().find_map(|c| c.error.as_ref()) {
            tracing::warn!(
                kind = p.r#type.as_deref().unwrap_or("?"),
                "the certificate authority could not check the domain"
            );
            return of_problem(p);
        }
    }
    "acme_refused"
}
