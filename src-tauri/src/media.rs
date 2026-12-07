use axum::{
    extract::{Path, Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, SocketAddr, TcpListener},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tower::ServiceExt;
use tower_http::{cors::CorsLayer, services::ServeFile};
use uuid::Uuid;

type OpenFiles = Arc<Mutex<HashMap<String, PathBuf>>>;

pub struct Media {
    address: SocketAddr,
    files: OpenFiles,
}

impl Media {
    pub fn start() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let files = OpenFiles::default();
        let router = Router::new()
            .route("/video/{token}", get(serve_video))
            .layer(CorsLayer::permissive())
            .with_state(files.clone());

        tauri::async_runtime::spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener)
                .expect("could not register the local video socket");
            if let Err(error) = axum::serve(listener, router).await {
                eprintln!("Local video server stopped: {error}");
            }
        });

        Ok(Self { address, files })
    }

    pub fn add(&self, path: PathBuf) -> String {
        // Only paths approved over Tauri IPC are readable. The URL never contains a file path.
        let token = Uuid::new_v4().simple().to_string();
        self.files
            .lock()
            .expect("open files lock")
            .insert(token.clone(), path);
        format!("http://{}/video/{token}", self.address)
    }

    pub fn remove(&self, url: &str) {
        if let Some((_, token)) = url.rsplit_once('/') {
            self.files.lock().expect("open files lock").remove(token);
        }
    }
}

async fn serve_video(
    State(files): State<OpenFiles>,
    Path(token): Path<String>,
    request: Request,
) -> Response {
    let path = files.lock().expect("open files lock").get(&token).cloned();
    let Some(path) = path else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match ServeFile::new(path).oneshot(request).await {
        Ok(response) => response.into_response(),
        Err(never) => match never {},
    }
}
