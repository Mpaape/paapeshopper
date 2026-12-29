//! A single authorized Android profile. Credentials never leave the device.
use reqwest::Client;
mod mercado_livre;
use shopper_domain::source::SourcePage;
use shopper_domain::{ErrorCode, PersonId, SourceError};

pub(crate) struct Device {
    owner: PersonId,
    endpoint: String,
    token: String,
    client: Client,
}

impl Device {
    pub(crate) fn configured() -> Option<Self> {
        let owner = PersonId::parse(std::env::var("SHOPPER_DEVICE_PERSON").ok()?).ok()?;
        let endpoint = std::env::var("SHOPPER_DEVICE_URL").ok()?;
        let url = reqwest::Url::parse(&endpoint).ok()?;
        if !matches!(url.scheme(), "https" | "http")
            || (url.scheme() == "http" && url.host_str() != Some("127.0.0.1"))
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        let token = std::env::var("SHOPPER_DEVICE_TOKEN").ok()?;
        if token.len() < 32 {
            return None;
        }
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(std::time::Duration::from_secs(90))
            .build()
            .ok()?;
        Some(Self {
            owner,
            endpoint,
            token,
            client,
        })
    }

    pub(crate) fn permits(&self, person: &PersonId, source: &str) -> bool {
        &self.owner == person && source == mercado_livre::SOURCE
    }

    pub(crate) async fn reachable(&self) -> bool {
        let response = self
            .client
            .get(format!("{}/health", self.endpoint.trim_end_matches('/')))
            .bearer_auth(&self.token)
            .timeout(std::time::Duration::from_secs(5))
            .send()
            .await;
        match response {
            Ok(response) if response.status().is_success() => response
                .json::<serde_json::Value>()
                .await
                .is_ok_and(|value| value["status"] == "ok"),
            _ => false,
        }
    }

    pub(crate) async fn search(&self, query: &str) -> Result<SourcePage, SourceError> {
        let response = self
            .client
            .post(format!(
                "{}/marketplace/search",
                self.endpoint.trim_end_matches('/')
            ))
            .bearer_auth(&self.token)
            .json(&serde_json::json!({"source":mercado_livre::SOURCE,"query":query}))
            .send()
            .await
            .map_err(|e| {
                SourceError::new(
                    if e.is_timeout() {
                        ErrorCode::UpstreamTimeout
                    } else {
                        ErrorCode::UpstreamUnavailable
                    },
                    "Android indisponível. Confira a conexão do aparelho.",
                )
            })?;
        if !response.status().is_success() {
            let error = response
                .json::<serde_json::Value>()
                .await
                .unwrap_or_default();
            return Err(match error["error"].as_str() {
                Some("auth_required") => SourceError::new(
                    ErrorCode::AuthRequired,
                    "Entre no Mercado Livre pelo Android.",
                ),
                Some("invalid_query") => SourceError::new(
                    ErrorCode::InvalidRequest,
                    "Use até 100 caracteres sem acentos na busca pelo Android.",
                ),
                _ => SourceError::new(
                    ErrorCode::UpstreamUnavailable,
                    "O Android não conseguiu ler o anúncio. Tente novamente.",
                ),
            });
        }
        mercado_livre::decode(response).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_profile_is_bound_to_one_person_and_marketplace() {
        let device = Device {
            owner: PersonId::parse("ana").unwrap(),
            endpoint: "http://127.0.0.1:8790".into(),
            token: String::new(),
            client: Client::new(),
        };
        assert!(device.permits(&device.owner, "mercado-livre"));
        assert!(!device.permits(&PersonId::parse("bia").unwrap(), "mercado-livre"));
        assert!(!device.permits(&device.owner, "olx"));
    }
}
