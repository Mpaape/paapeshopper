//! The calls to the shop. Every one starts here: nothing listens on this
//! computer.

use std::time::Duration;

use anyhow::{bail, Context, Result};
use reqwest::{Certificate, Client, StatusCode};
use serde::de::DeserializeOwned;
use serde::Serialize;
use shopper_domain::devices::{
    PairRequest, Paired, Report, ReportReply, Turn, TurnReply, PROTOCOL,
};
use shopper_domain::JobId;
use url::Url;

/// Longer than the shop keeps a call waiting for work.
const LIMIT: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct Shop {
    client: Client,
    base: String,
    token: String,
}

/// The shop took this device away, or the pairing was never made.
#[derive(Debug)]
pub struct Removed;

impl std::fmt::Display for Removed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "este aparelho não está mais pareado com a loja; gere outro código em Lojas, Aparelhos",
        )
    }
}

impl std::error::Error for Removed {}

/// `https`, or this same computer: what goes to the shop has a secret in it.
pub fn address(text: &str) -> Result<String> {
    let url = Url::parse(text.trim()).context("o endereço da loja não é válido")?;
    let here = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    if !(url.scheme() == "https" || url.scheme() == "http" && here) {
        bail!("o endereço da loja precisa começar com https://");
    }
    if !url.username().is_empty() || url.password().is_some() || url.query().is_some() {
        bail!("use só o endereço da loja, sem usuário nem parâmetros");
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

impl Shop {
    /// `extra` is a certificate in PEM, for a shop whose authority the system
    /// does not know.
    pub fn new(base: &str, token: &str, extra: Option<&[u8]>) -> Result<Self> {
        let mut client = Client::builder()
            .timeout(LIMIT)
            // A sign-in page in the way must be seen as such, not followed.
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("paapeshopper-aparelho");
        if let Some(pem) = extra {
            let certificate = Certificate::from_pem(pem).context("o certificado não é um PEM")?;
            client = client.add_root_certificate(certificate);
        }
        Ok(Self {
            client: client.build()?,
            base: address(base)?,
            token: token.to_owned(),
        })
    }

    async fn call<T: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> Result<T> {
        let mut request = self
            .client
            .post(format!("{}/api/v1/devices/{path}", self.base))
            .json(body);
        if !self.token.is_empty() {
            request = request.bearer_auth(&self.token);
        }
        let answer = request.send().await.context("a loja não respondeu")?;
        let status = answer.status();
        if status == StatusCode::UNAUTHORIZED {
            // A proxy in front may refuse as well: only the shop's own words
            // mean that the device was taken away.
            let ours = answer
                .json::<serde_json::Value>()
                .await
                .is_ok_and(|body| body["code"] == "unauthorized");
            if ours && self.token.is_empty() {
                bail!(
                    "o código está errado, já foi usado ou venceu; gere outro em Lojas, Aparelhos"
                );
            }
            if ours {
                return Err(Removed.into());
            }
            bail!("algo na frente da loja pediu identificação; o caminho /api/v1/devices precisa passar direto");
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            bail!("muitos códigos errados em pouco tempo; espere um minuto");
        }
        if status.is_redirection() {
            bail!("a loja respondeu com um desvio; o caminho /api/v1/devices precisa passar direto pelo proxy");
        }
        if !status.is_success() {
            let body = answer.json::<serde_json::Value>().await.unwrap_or_default();
            bail!(
                "a loja respondeu {status}: {}",
                body["message"].as_str().unwrap_or("sem explicação")
            );
        }
        answer
            .json()
            .await
            .context("a resposta não é da loja; confira o endereço")
    }

    pub async fn pair(&self, code: &str, name: &str) -> Result<Paired> {
        self.call(
            "pair",
            &PairRequest {
                protocol: PROTOCOL,
                code: code.to_owned(),
                name: name.to_owned(),
            },
        )
        .await
    }

    pub async fn turn(&self, turn: &Turn) -> Result<TurnReply> {
        self.call("turn", turn).await
    }

    pub async fn report(&self, work: &JobId, report: &Report) -> Result<ReportReply> {
        self.call(&format!("work/{work}"), report).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shop_is_called_only_where_the_secret_is_safe() {
        assert_eq!(
            address("https://shopper.example.org/").unwrap(),
            "https://shopper.example.org"
        );
        assert!(address("http://127.0.0.1:8787").is_ok());
        for bad in [
            "http://shopper.example.org",
            "http://192.0.2.4:8787",
            "https://ana:x@shopper.example.org",
            "shopper.example.org",
            "ftp://shopper.example.org",
        ] {
            assert!(address(bad).is_err(), "{bad}");
        }
    }
}
