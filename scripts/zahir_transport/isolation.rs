//! Run only against the local synthetic CA fixture created by the Python runner.
use native_tls::TlsConnector;
use reqwest::{redirect::Policy, Client};
use std::{env, fs, path::Path, time::Duration};

fn connector() -> TlsConnector {
    TlsConnector::builder()
        .request_alpns(&["h2", "http/1.1"])
        .build()
        .unwrap()
}
fn client(tls: TlsConnector) -> Client {
    Client::builder()
        .tls_backend_preconfigured(tls)
        .no_proxy()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap()
}
async fn request(c: &Client, address: &str, tag: &str) -> bool {
    let result = c.get(address).header("X-Fixture", tag).send().await;
    match result {
        Ok(res) => {
            assert!(res.status().is_success());
            assert_eq!(res.text().await.unwrap(), tag);
            true
        }
        Err(e) => {
            assert!(
                e.is_connect() && format!("{e:?}").contains("certificate verify failed"),
                "unexpected failure {e:?}"
            );
            false
        }
    }
}
// All resolution is pinned to the loopback fixture, including the proxy target.
async fn policy(port: u16, proxy: u16) {
    let address = format!("127.0.0.1:{port}").parse().unwrap();
    let builder = || {
        Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(30))
            .resolve("fixture.invalid", address)
            .resolve("wrong.invalid", address)
    };
    let first = builder().build().unwrap();
    let second = builder().build().unwrap();
    let via_proxy = builder()
        .proxy(reqwest::Proxy::https(format!("http://127.0.0.1:{proxy}")).unwrap())
        .build()
        .unwrap();
    let base = format!("https://fixture.invalid:{port}");
    for (client, tag) in [
        (&first, "a"),
        (&second, "b"),
        (&first, "a"),
        (&via_proxy, "p"),
    ] {
        let res = client
            .get(format!("{base}/{tag}"))
            .bearer_auth(format!("synthetic-{tag}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(res.text().await.unwrap(), tag);
    }
    let retry = || {
        second
            .get(format!("{base}/retry"))
            .bearer_auth("synthetic-retry")
    };
    for expected in [503, 200] {
        let reply = retry().send().await.unwrap();
        assert_eq!(reply.status(), expected);
        assert_eq!(reply.text().await.unwrap(), "retry");
    }
    let redirect = first.get(format!("{base}/redirect")).send().await.unwrap();
    assert_eq!(redirect.status(), 302);
    let err = first
        .get(format!("https://wrong.invalid:{port}/"))
        .send()
        .await
        .unwrap_err();
    assert!(err.is_connect() && format!("{err:?}").contains("certificate verify failed"));
    let started = std::time::Instant::now();
    let delayed = second
        .get(format!("{base}/timeout"))
        .send()
        .await
        .unwrap_err();
    assert!(delayed.is_timeout());
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_secs(30));
    println!("timeout_ms={}", elapsed.as_millis());
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    if env::args().nth(3).as_deref() == Some("policy") {
        policy(
            env::args().nth(1).unwrap().parse().unwrap(),
            env::args().nth(2).unwrap().parse().unwrap(),
        )
        .await;
        return;
    }
    let address = format!(
        "https://127.0.0.1:{}/",
        env::args().nth(1).unwrap().parse::<u16>().unwrap()
    );
    let trust = env::args().nth(2).unwrap();
    assert_eq!(Path::new(&trust).parent().unwrap(), Path::new("trust"));
    let first = connector();
    let mode = env::args().nth(3).unwrap();
    let original = client(first.clone());
    let other = match mode.as_str() {
        "clone" => client(first),
        "pool" => original.clone(),
        "independent" => client(connector()),
        _ => panic!("unknown comparison"),
    };
    let isolated = client(connector());
    assert!(request(&original, &address, "first").await);
    fs::remove_file(&trust).unwrap();
    let sibling = request(&other, &address, "other").await;
    let separate = request(&isolated, &address, "separate").await;
    let next = request(&client(connector()), &address, "next").await;
    println!("{mode}={sibling} independent={separate} next_batch={next}");
    assert!(!separate && !next);
    assert_eq!(sibling, separate, "shared lazy trust cache");
}
