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

type OpenFiles = Arc<Mutex<HashMap<String, Arc<MediaFile>>>>;

pub struct SourceRates {
    pub video: Option<u64>,
    pub audio: Vec<SourceAudioRate>,
}

pub struct SourceAudioRate {
    pub bitrate: u64,
    pub aac_limit: Option<u64>,
}

pub struct MediaFile {
    pub original: PathBuf,
    pub source_video_index: Option<usize>,
    pub export_rates: Mutex<Option<SourceRates>>,
    preview: Option<tempfile::TempPath>,
}

impl MediaFile {
    pub fn path(&self) -> &std::path::Path {
        self.preview.as_deref().unwrap_or(&self.original)
    }
}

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

    pub fn add(&self, original: PathBuf) -> String {
        self.register(MediaFile {
            original,
            source_video_index: None,
            export_rates: Mutex::default(),
            preview: None,
        })
    }

    pub fn add_preview(
        &self,
        original: PathBuf,
        preview: tempfile::TempPath,
        source_video_index: usize,
    ) -> String {
        self.register(MediaFile {
            original,
            source_video_index: Some(source_video_index),
            export_rates: Mutex::default(),
            preview: Some(preview),
        })
    }

    fn register(&self, file: MediaFile) -> String {
        // Only paths approved over Tauri IPC are readable. The URL never contains a file path.
        let token = Uuid::new_v4().simple().to_string();
        self.files
            .lock()
            .expect("open files lock")
            .insert(token.clone(), Arc::new(file));
        format!("http://{}/video/{token}", self.address)
    }

    pub fn file(&self, url: &str) -> Option<Arc<MediaFile>> {
        let (_, token) = url.rsplit_once('/')?;
        self.files
            .lock()
            .expect("open files lock")
            .get(token)
            .cloned()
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
    let file = files.lock().expect("open files lock").get(&token).cloned();
    let Some(file) = file else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match ServeFile::new(file.path()).oneshot(request).await {
        Ok(response) => response.into_response(),
        Err(never) => match never {},
    }
}
