#![forbid(unsafe_code)]

mod capture;
mod https;
mod input;
mod pairing;
mod viewer;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use axum::Router;
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use tokio::net::UdpSocket;
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;

use capture::{Screen, Source};
use input::Input;
use pairing::Pairing;
use viewer::Viewer;

const PORT: u16 = 8471;
const USAGE: &str =
    "usage: heliograph [--extend | --test-pattern] [--software] [--port PORT] [--no-pairing]";
const PAIR_PAGE: &str = include_str!("pair.html");

struct App {
    ip: IpAddr,
    /// The viewer page.
    page: String,
    pairing: Pairing,
    /// Lets every device in without a code.
    no_pairing: bool,
    /// Encodes on the CPU even if the GPU can.
    software: bool,
    source: Arc<Source>,
    input: mpsc::UnboundedSender<Input>,
    /// The page that watches, by the ID it chose.
    viewer: Mutex<Option<(String, JoinHandle<()>)>>,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut kind = Some(Screen::Mirror);
    let mut no_pairing = false;
    let mut software = false;
    let mut port = PORT;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--extend" => kind = Some(Screen::Extend),
            "--test-pattern" => kind = None,
            "--no-pairing" => no_pairing = true,
            "--software" => software = true,
            "--port" => port = args.next().and_then(|p| p.parse().ok()).ok_or(USAGE)?,
            _ => return Err(USAGE.into()),
        }
    }
    let (source, remote) = match kind {
        Some(kind) => {
            println!(
                "Approve the screen in the GNOME dialog. For mouse and keyboard, also switch on \"Allow Remote Interaction\"."
            );
            Source::desktop(kind).await?
        }
        None => (Source::TestPattern, None),
    };
    let mut page = include_str!("viewer.html").to_owned();
    if remote.is_none() {
        println!("View only: no mouse or keyboard access.");
        page = page.replace("data-input=\"yes\"", "data-input=\"no\"");
    }
    let source = Arc::new(source);
    str0m::crypto::from_feature_flags().install_process_default();

    let ip = local_ip().await;
    let (listener, fingerprint) = https::Listener::bind(SocketAddr::new(ip, port)).await?;
    let (input, inputs) = mpsc::unbounded_channel();
    let app = Arc::new(App {
        ip,
        page,
        pairing: Pairing::new(),
        no_pairing,
        software,
        source: source.clone(),
        input,
        viewer: Mutex::new(None),
    });
    println!("Open https://{ip}:{port} on a device in the same network.");
    println!("Certificate SHA-256: {fingerprint}");
    if no_pairing {
        println!("WARNING: pairing is off. Anyone on this network can open this screen.");
    } else {
        println!("Pairing code: {}", app.pairing.code());
    }
    let app = Router::new()
        .route("/", get(index))
        .route("/pair", post(pair))
        .route("/connect", post(connect))
        .with_state(app);
    tokio::select! {
        served = axum::serve(listener, app).into_future() => served?,
        ended = async {
            match remote {
                Some(remote) => remote.run(inputs).await,
                None => std::future::pending().await,
            }
        } => {
            ended?;
            return Err("GNOME closed the input connection".into());
        }
        closed = source.closed() => {
            closed?;
            return Err("GNOME ended the screen sharing session".into());
        }
    }
    Ok(())
}

fn is_paired(app: &App, headers: &HeaderMap) -> bool {
    if app.no_pairing {
        return true;
    }
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|cookies| cookies.to_str().ok())
        .any(|cookies| app.pairing.is_paired(cookies))
}

async fn index(State(app): State<Arc<App>>, headers: HeaderMap) -> Html<String> {
    Html(if is_paired(&app, &headers) {
        app.page.clone()
    } else {
        PAIR_PAGE.to_owned()
    })
}

/// Takes the pairing form. A browser sends it as `code=...`.
async fn pair(State(app): State<Arc<App>>, form: String) -> Response {
    let code = form.strip_prefix("code=").unwrap_or_default();
    let Some(cookie) = app.pairing.redeem(code) else {
        let error = r#"<p role="alert">Wrong code. Codes work once, so check for a newer one.</p>"#;
        let page = PAIR_PAGE.replace("<!--error-->", error);
        return (StatusCode::FORBIDDEN, Html(page)).into_response();
    };
    println!(
        "Device paired. Code for another device: {}",
        app.pairing.code()
    );
    ([(header::SET_COOKIE, cookie)], Redirect::to("/")).into_response()
}

/// Swaps an SDP offer for an answer. A new viewer replaces the current one, but a page that only
/// reconnects does not, or two open pages would keep taking the screen from each other.
/// The query is the page's ID, plus `&retry` when it reconnects.
async fn connect(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    offer: String,
) -> Result<String, (StatusCode, String)> {
    if !is_paired(&app, &headers) {
        return Err((StatusCode::UNAUTHORIZED, "reload to pair again".into()));
    }
    let query = query.unwrap_or_default();
    let (id, retry) = match query.strip_suffix("&retry") {
        Some(id) => (id, true),
        None => (query.as_str(), false),
    };
    let (viewer, answer) = Viewer::accept(app.ip, &offer)
        .await
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
    let mut current = app.viewer.lock().await;
    let taken = current
        .as_ref()
        .is_some_and(|(other, task)| other != id && !task.is_finished());
    if retry && taken {
        return Err((StatusCode::CONFLICT, "another device is watching".into()));
    }
    if let Some((_, old)) = current.take() {
        old.abort();
        let _ = old.await;
    }
    let encoder = app
        .source
        .start(app.software)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let input = app.input.clone();
    let task = tokio::spawn(async move {
        if let Err(e) = viewer.run(encoder, input).await {
            eprintln!("viewer stopped: {e}");
        }
    });
    *current = Some((id.to_owned(), task));
    Ok(answer)
}

/// The address on the default route's network. Connecting a UDP socket sends nothing.
async fn local_ip() -> IpAddr {
    let route = async {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
        socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).await?;
        socket.local_addr()
    };
    route.await.map_or(Ipv4Addr::LOCALHOST.into(), |a| a.ip())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn offer(app: &Arc<App>, headers: HeaderMap) -> StatusCode {
        let result = connect(
            State(app.clone()),
            headers,
            RawQuery(None),
            "bad offer".into(),
        );
        result.await.unwrap_err().0
    }

    #[tokio::test]
    async fn only_paired_devices_get_in() {
        let mut app = App {
            ip: Ipv4Addr::LOCALHOST.into(),
            page: "viewer".into(),
            pairing: Pairing::new(),
            no_pairing: false,
            software: false,
            source: Arc::new(Source::TestPattern),
            input: mpsc::unbounded_channel().0,
            viewer: Mutex::new(None),
        };
        app.no_pairing = true;
        assert!(is_paired(&app, &HeaderMap::new()));
        app.no_pairing = false;
        let app = Arc::new(app);

        let stranger = HeaderMap::new();
        assert_eq!(
            index(State(app.clone()), stranger.clone()).await.0,
            PAIR_PAGE
        );
        assert_eq!(offer(&app, stranger).await, StatusCode::UNAUTHORIZED);

        let refused = pair(State(app.clone()), "code=wrong".into()).await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert!(!refused.headers().contains_key(header::SET_COOKIE));

        let accepted = pair(State(app.clone()), format!("code={}", app.pairing.code())).await;
        let cookie = accepted.headers()[header::SET_COOKIE].to_str().unwrap();
        let session = cookie.split(';').next().unwrap();
        let paired = HeaderMap::from_iter([(header::COOKIE, session.parse().unwrap())]);
        assert_eq!(index(State(app.clone()), paired.clone()).await.0, "viewer");
        // Past the pairing check, so the broken offer itself is refused.
        assert_eq!(offer(&app, paired).await, StatusCode::BAD_REQUEST);
    }
}
