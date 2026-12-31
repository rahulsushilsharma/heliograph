#![forbid(unsafe_code)]

mod capture;
mod clipboard;
mod control;
mod https;
mod input;
mod mirror;
mod pairing;
mod viewer;

use std::hash::{DefaultHasher, Hash, Hasher};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use ashpd::desktop::ResponseError;
use axum::Router;
use axum::extract::connect_info::{ConnectInfo, Connected};
use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::serve::IncomingStream;
use tokio::net::UdpSocket;
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio::task::JoinHandle;

use capture::{Screen, Source};
use control::Report;
use input::Input;
use pairing::Pairing;
use viewer::Viewer;

const PORT: u16 = 8471;
const USAGE: &str = "usage: heliograph [--extend | --test-pattern] [--software] [--port PORT] [--no-pairing] [--no-clipboard] [--control]";
const PAIR_PAGE: &str = include_str!("pair.html");

type Error = Box<dyn std::error::Error + Send + Sync>;

struct Options {
    /// The test pattern if there is none.
    screen: Option<Screen>,
    /// Lets every device in without a code.
    no_pairing: bool,
    /// Shares copied text with the viewer.
    clipboard: bool,
    /// Encodes on the CPU even if the GPU can.
    software: bool,
    port: u16,
    report: Report,
}

struct App {
    ip: IpAddr,
    /// The viewer page.
    page: String,
    /// Changes with the page.
    page_id: String,
    pairing: Pairing,
    no_pairing: bool,
    software: bool,
    report: Report,
    source: Arc<Source>,
    input: mpsc::UnboundedSender<Input>,
    /// Text copied on this computer.
    copied: broadcast::Sender<String>,
    /// The page that watches, by the ID it chose.
    viewer: Mutex<Option<(String, JoinHandle<()>)>>,
}

/// The address of a browser.
#[derive(Clone)]
struct Peer(IpAddr);

impl Connected<IncomingStream<'_, https::Listener>> for Peer {
    fn connect_info(stream: IncomingStream<'_, https::Listener>) -> Self {
        Self(stream.remote_addr().ip())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Error> {
    let mut options = Options {
        screen: Some(Screen::Mirror),
        no_pairing: false,
        clipboard: true,
        software: false,
        port: PORT,
        report: Report { control: false },
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--extend" => options.screen = Some(Screen::Extend),
            "--test-pattern" => options.screen = None,
            "--no-pairing" => options.no_pairing = true,
            "--no-clipboard" => options.clipboard = false,
            "--software" => options.software = true,
            "--control" => options.report.control = true,
            "--port" => {
                options.port = args.next().and_then(|p| p.parse().ok()).ok_or(USAGE)?;
            }
            _ => return Err(USAGE.into()),
        }
    }
    if !options.report.control {
        return share(options).await;
    }
    let shared = tokio::select! {
        shared = share(options) => shared,
        closed = control::closed() => closed.map_err(Error::from),
    };
    if let Err(e) = &shared {
        println!("error {}", e.to_string().replace('\n', " "));
    }
    shared
}

/// Shares the screen until something fails or the desktop ends it.
async fn share(options: Options) -> Result<(), Error> {
    let Options {
        screen,
        no_pairing,
        clipboard,
        software,
        port,
        report,
    } = options;
    let (source, remote) = match screen {
        Some(kind) => {
            if !report.control {
                println!(
                    "Approve the screen in your desktop's dialog. For mouse and keyboard, also allow remote control there (on GNOME: \"Allow Remote Interaction\")."
                );
            }
            Source::desktop(kind, clipboard)
                .await
                .map_err(|e| match e.downcast_ref() {
                    Some(ashpd::Error::Response(ResponseError::Cancelled)) => {
                        "the sharing dialog was cancelled".into()
                    }
                    _ => e,
                })?
        }
        None => (Source::TestPattern, None),
    };
    let mut page = include_str!("viewer.html").to_owned();
    if remote.is_none() {
        report.say("view-only", "", "View only: no mouse or keyboard access.");
        page = page.replace("data-input=\"yes\"", "data-input=\"no\"");
    }
    if remote.as_ref().is_none_or(|r| r.clipboard.is_none()) {
        page = page.replace("data-clipboard=\"yes\"", "data-clipboard=\"no\"");
    }
    let mut hash = DefaultHasher::new();
    page.hash(&mut hash);
    let page_id = format!("{:x}", hash.finish());
    page = page.replace("data-page=\"\"", &format!("data-page=\"{page_id}\""));
    let source = Arc::new(source);
    let mirrored = source.clone();
    tokio::spawn(async move { mirrored.keep_mirroring().await });
    str0m::crypto::from_feature_flags().install_process_default();

    let ip = local_ip().await;
    let (listener, fingerprint) = https::Listener::bind(SocketAddr::new(ip, port)).await?;
    let (input, inputs) = mpsc::unbounded_channel();
    // Only the newest text matters.
    let copied = broadcast::Sender::new(1);
    let app = Arc::new(App {
        ip,
        page,
        page_id,
        pairing: Pairing::new(),
        no_pairing,
        software,
        report,
        source: source.clone(),
        input,
        copied: copied.clone(),
        viewer: Mutex::new(None),
    });
    let address = format!("https://{ip}:{port}");
    report.say(
        "address",
        &address,
        &format!("Open {address} on a device in the same network."),
    );
    report.say(
        "fingerprint",
        &fingerprint,
        &format!("Certificate SHA-256: {fingerprint}"),
    );
    if no_pairing {
        report.say(
            "no-pairing",
            "",
            "WARNING: pairing is off. Anyone on this network can open this screen.",
        );
    } else {
        let code = app.pairing.code();
        report.say("code", &code, &format!("Pairing code: {code}"));
    }
    let app = Router::new()
        .route("/", get(index))
        .route("/pair", post(pair))
        .route("/connect", post(connect))
        .with_state(app)
        .into_make_service_with_connect_info::<Peer>();
    tokio::select! {
        served = axum::serve(listener, app).into_future() => served?,
        ended = async {
            match remote {
                Some(remote) => remote.run(inputs, copied).await,
                None => std::future::pending().await,
            }
        } => {
            ended?;
            return Err("the desktop closed the input connection".into());
        }
        closed = source.closed() => {
            closed?;
            return Err("the desktop ended the screen sharing session".into());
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
    let code = app.pairing.code();
    app.report.say(
        "code",
        &code,
        &format!("Device paired. Code for another device: {code}"),
    );
    ([(header::SET_COOKIE, cookie)], Redirect::to("/")).into_response()
}

/// Swaps an SDP offer for an answer. A new viewer replaces the current one, but a page that only
/// reconnects does not, or two open pages would keep taking the screen from each other.
/// The query is the ID the page chose, `&` and its `page_id`, plus `&retry` when it reconnects.
async fn connect(
    State(app): State<Arc<App>>,
    ConnectInfo(Peer(peer)): ConnectInfo<Peer>,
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
    // An open page reconnects by itself, also to a newer host, which may talk to it differently.
    let Some(id) = id.strip_suffix(&format!("&{}", app.page_id)) else {
        return Err((
            StatusCode::UNAUTHORIZED,
            "reload to get the new page".into(),
        ));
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
    let copied = app.copied.subscribe();
    let report = app.report;
    let task = tokio::spawn(async move {
        if let Err(e) = viewer
            .run(encoder, input, copied, || report.watch(peer))
            .await
        {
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

    async fn offer(app: &Arc<App>, headers: HeaderMap, query: &str) -> StatusCode {
        let result = connect(
            State(app.clone()),
            ConnectInfo(Peer(Ipv4Addr::LOCALHOST.into())),
            headers,
            RawQuery(Some(query.into())),
            "bad offer".into(),
        );
        result.await.unwrap_err().0
    }

    #[tokio::test]
    async fn only_paired_devices_get_in() {
        let mut app = App {
            ip: Ipv4Addr::LOCALHOST.into(),
            page: "viewer".into(),
            page_id: "new".into(),
            pairing: Pairing::new(),
            no_pairing: false,
            software: false,
            report: Report { control: false },
            source: Arc::new(Source::TestPattern),
            input: mpsc::unbounded_channel().0,
            copied: broadcast::Sender::new(1),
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
        let refused = offer(&app, stranger, "id&new").await;
        assert_eq!(refused, StatusCode::UNAUTHORIZED);

        let refused = pair(State(app.clone()), "code=wrong".into()).await;
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert!(!refused.headers().contains_key(header::SET_COOKIE));

        let accepted = pair(State(app.clone()), format!("code={}", app.pairing.code())).await;
        let cookie = accepted.headers()[header::SET_COOKIE].to_str().unwrap();
        let session = cookie.split(';').next().unwrap();
        let paired = HeaderMap::from_iter([(header::COOKIE, session.parse().unwrap())]);
        assert_eq!(index(State(app.clone()), paired.clone()).await.0, "viewer");
        // Past the pairing check, so the broken offer itself is refused.
        for query in ["id&new", "id&new&retry"] {
            let refused = offer(&app, paired.clone(), query).await;
            assert_eq!(refused, StatusCode::BAD_REQUEST);
        }
        // Pages from another version have to reload.
        for query in ["", "id", "id&retry", "id&old&retry"] {
            let refused = offer(&app, paired.clone(), query).await;
            assert_eq!(refused, StatusCode::UNAUTHORIZED);
        }
    }
}
