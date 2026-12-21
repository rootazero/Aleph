#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn first_ai_lists_both_local_formats_and_bounds_responses() {
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        for (route, body, expected) in [
            (
                "/api/tags",
                r#"{"models":[{"name":"local:7b"}]}"#.to_owned(),
                Ok(vec!["local:7b".to_owned()]),
            ),
            (
                "/v1/models",
                r#"{"data":[{"id":"model"}]}"#.to_owned(),
                Ok(vec!["model".to_owned()]),
            ),
            ("/empty", r#"{"data":[]}"#.to_owned(), Ok(vec![])),
            ("/invalid", "{}".to_owned(), Err("Invalid")),
            ("/large", "x".repeat(MAX_BYTES + 1), Err("TooLarge")),
        ] {
            Mock::given(path(route))
                .respond_with(ResponseTemplate::new(200).set_body_string(body))
                .expect(1)
                .mount(&server)
                .await;
            assert_eq!(
                list(&client, &format!("{}{route}", server.uri())).await,
                expected
            );
        }
    }

    #[test]
    fn first_ai_local_discovery() {
        assert_eq!(local_url("ollama"), Some("http://127.0.0.1:11434/api/tags"));
        assert_eq!(
            local_url("lmstudio"),
            Some("http://127.0.0.1:1234/v1/models")
        );
        assert_eq!(local_url("other"), None);
    }
}

use super::model_catalog::discovery::parse_listing;
use serde::Serialize;
use std::time::Duration;

const MAX_BYTES: usize = 256 * 1024;

fn local_url(service: &str) -> Option<&'static str> {
    match service {
        "ollama" => Some("http://127.0.0.1:11434/api/tags"),
        "lmstudio" => Some("http://127.0.0.1:1234/v1/models"),
        _ => None,
    }
}

#[derive(Serialize)]
pub(crate) struct LocalServiceResult {
    service: &'static str,
    status: &'static str,
    models: Vec<String>,
}

async fn list(client: &reqwest::Client, url: &str) -> Result<Vec<String>, &'static str> {
    let mut response = client.get(url).send().await.map_err(|_| "Refused")?;
    if !response.status().is_success() {
        return Err("Refused");
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BYTES as u64)
    {
        return Err("TooLarge");
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "Invalid")? {
        if body.len() + chunk.len() > MAX_BYTES {
            return Err("TooLarge");
        }
        body.extend_from_slice(&chunk);
    }
    parse_listing(std::str::from_utf8(&body).map_err(|_| "Invalid")?)
        .map(|rows| rows.into_iter().map(|row| row.id).collect())
        .ok_or("Invalid")
}

async fn discover(service: &'static str) -> LocalServiceResult {
    let result = match (
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build(),
        local_url(service),
    ) {
        (Ok(client), Some(url)) => {
            tokio::time::timeout(Duration::from_millis(1500), list(&client, url))
                .await
                .unwrap_or(Err("Timeout"))
        }
        _ => Err("Refused"),
    };
    let (status, models) = match result {
        Ok(models) if models.is_empty() => ("Empty", models),
        Ok(models) => ("Ready", models),
        Err(status) => (status, Vec::new()),
    };
    LocalServiceResult {
        service,
        status,
        models,
    }
}

pub(crate) async fn discover_local() -> Vec<LocalServiceResult> {
    let (ollama, studio) = tokio::join!(discover("ollama"), discover("lmstudio"));
    vec![ollama, studio]
}
