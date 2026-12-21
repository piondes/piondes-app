//! Mise à jour du serveur depuis les releases GitHub : indicateur de
//! nouvelle version dans les réglages, téléchargement du binaire de la
//! release puis installation. L'installation passe par `sudo install`
//! avec le mot de passe saisi dans l'interface (le serveur n'est jamais
//! root et aucune entrée sudoers n'est requise pour ce flux) ; le
//! service utilisateur est ensuite redémarré — la réponse part avant
//! l'arrêt du serveur, l'interface attend son retour.
//!
//! Surcharges d'environnement (tests) : `PIONDES_UPDATE_API` (URL de
//! l'API GitHub), `PIONDES_UPDATE_DIR` (répertoire de téléchargement),
//! `PIONDES_UPDATE_TARGET` (chemin d'installation), `PIONDES_UPDATE_SUDO`
//! (vide : `install` appelé directement, sans sudo) et
//! `PIONDES_UPDATE_RESTART` (vide : pas de redémarrage).

use std::{path::PathBuf, process::Stdio, sync::LazyLock};

use axum::{http::StatusCode, routing::get, Json, Router};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use super::ApiError;

/// Taille de téléchargement au-delà de laquelle on refuse : un binaire
/// piondes fait quelques dizaines de Mo, jamais plus.
const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;

fn http() -> &'static reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(reqwest::Client::new);
    &CLIENT
}

pub fn routes() -> Router<crate::api::AppState> {
    Router::new()
        .route("/api/system/update", get(update_status))
        .route(
            "/api/system/update/download",
            axum::routing::post(update_download),
        )
        .route(
            "/api/system/update/apply",
            axum::routing::post(update_apply),
        )
}

/// Release GitHub telle que servie par l'API /releases/latest.
#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

async fn latest_release() -> Result<GithubRelease, String> {
    let base = std::env::var("PIONDES_UPDATE_API")
        .unwrap_or_else(|_| String::from("https://api.github.com"));
    let url = format!("{base}/repos/piondes/piondes-app/releases/latest");
    let response = http()
        .get(&url)
        .header(
            "User-Agent",
            format!("piondes/{}", env!("CARGO_PKG_VERSION")),
        )
        .header("Accept", "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|err| format!("vérification impossible : {err}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "vérification impossible : GitHub a répondu {}",
            response.status()
        ));
    }
    let body = response
        .text()
        .await
        .map_err(|err| format!("réponse GitHub illisible : {err}"))?;
    serde_json::from_str(&body).map_err(|err| format!("réponse GitHub illisible : {err}"))
}

/// Suffixe d'asset attendu pour l'architecture courante (releases CI :
/// aarch64 pour les Pi 3-5, armv7 pour les Pi 1-2) ; aucune release
/// publiée pour les machines de développement.
fn arch_asset_suffix() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "aarch64" => Some("aarch64"),
        "arm" => Some("armv7"),
        _ => None,
    }
}

/// Comparaison simple de versions pointées (« 0.3.1 » > « 0.2.0 ») :
/// les tags de release sont v0.2.0, v0.3.0…
fn version_newer(latest: &str, current: &str) -> bool {
    fn parts(version: &str) -> Vec<u64> {
        version
            .trim_start_matches('v')
            .split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    }
    let (latest, current) = (parts(latest), parts(current));
    for index in 0..latest.len().max(current.len()) {
        let left = latest.get(index).copied().unwrap_or(0);
        let right = current.get(index).copied().unwrap_or(0);
        if left != right {
            return left > right;
        }
    }
    false
}

/// État de la mise à jour, affiché par les réglages.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct UpdateStatus {
    /// Version du serveur en cours d'exécution.
    pub current: String,
    /// Version de la dernière release GitHub (null si la vérification échoue).
    pub latest: Option<String>,
    /// Une release plus récente que la version courante existe.
    pub available: bool,
    /// Nom du binaire de la release pour cette architecture (null si aucun).
    pub asset: Option<String>,
    /// Explication quand la vérification a échoué (réseau, rate limit…).
    pub detail: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/system/update",
    tag = "système",
    description = "Compare la version courante à la dernière release GitHub de piondes.",
    responses((status = 200, description = "État de la mise à jour (available, détail en cas d'échec réseau)", body = UpdateStatus))
)]
pub(crate) async fn update_status() -> Json<UpdateStatus> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    match latest_release().await {
        Ok(release) => {
            let latest = release.tag_name.trim_start_matches('v').to_string();
            let available = version_newer(&latest, &current);
            let asset = arch_asset_suffix().and_then(|suffix| {
                let name = format!("piondes-{latest}-{suffix}");
                release
                    .assets
                    .iter()
                    .find(|asset| asset.name == name)
                    .map(|_| name)
            });
            Json(UpdateStatus {
                current,
                latest: Some(latest),
                available,
                asset,
                detail: None,
            })
        }
        Err(detail) => Json(UpdateStatus {
            current,
            latest: None,
            available: false,
            asset: None,
            detail: Some(detail),
        }),
    }
}

/// Binaire téléchargé, prêt à installer.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct UpdateDownload {
    /// Chemin local du binaire téléchargé.
    pub path: String,
    /// Taille en octets.
    pub size: u64,
}

fn download_dir() -> PathBuf {
    std::env::var("PIONDES_UPDATE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp/updatepiondes"))
}

#[utoipa::path(
    post,
    path = "/api/system/update/download",
    tag = "système",
    description = "Télécharge le binaire de la dernière release (si plus récente) vers /tmp/updatepiondes.",
    responses(
        (status = 200, description = "Binaire téléchargé", body = UpdateDownload),
        (status = 503, description = "Réseau indisponible ou aucun binaire pour cette architecture")
    )
)]
pub(crate) async fn update_download() -> Result<Json<UpdateDownload>, ApiError> {
    let release = latest_release().await.map_err(ApiError::Unavailable)?;
    let latest = release.tag_name.trim_start_matches('v');
    let suffix = arch_asset_suffix().ok_or_else(|| {
        ApiError::Unavailable(String::from("aucun binaire pour cette architecture"))
    })?;
    let name = format!("piondes-{latest}-{suffix}");
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == name)
        .ok_or_else(|| ApiError::Unavailable(format!("asset « {name} » absent de la release")))?;
    if !version_newer(latest, env!("CARGO_PKG_VERSION")) {
        return Err(ApiError::Unavailable(String::from(
            "la dernière release n'est pas plus récente que la version installée",
        )));
    }

    let dir = download_dir();
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|err| ApiError::Unavailable(format!("création de {} : {err}", dir.display())))?;
    let path = dir.join("piondes");

    let response = http()
        .get(&asset.browser_download_url)
        .header(
            "User-Agent",
            format!("piondes/{}", env!("CARGO_PKG_VERSION")),
        )
        .send()
        .await
        .map_err(|err| ApiError::Unavailable(format!("téléchargement : {err}")))?;
    if !response.status().is_success() {
        return Err(ApiError::Unavailable(format!(
            "téléchargement : GitHub a répondu {}",
            response.status()
        )));
    }

    let mut file = tokio::fs::File::create(&path)
        .await
        .map_err(|err| ApiError::Unavailable(format!("écriture : {err}")))?;
    let mut size: u64 = 0;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|err| ApiError::Unavailable(format!("téléchargement : {err}")))?;
        size += chunk.len() as u64;
        if size > MAX_DOWNLOAD_BYTES {
            return Err(ApiError::Unavailable(String::from(
                "téléchargement abandonné : taille inattendue",
            )));
        }
        file.write_all(&chunk)
            .await
            .map_err(|err| ApiError::Unavailable(format!("écriture : {err}")))?;
    }
    file.flush()
        .await
        .map_err(|err| ApiError::Unavailable(format!("écriture : {err}")))?;
    tracing::info!(size, "mise à jour téléchargée dans {}", path.display());

    Ok(Json(UpdateDownload {
        path: path.display().to_string(),
        size,
    }))
}

/// Installation avec le mot de passe sudo saisi dans l'interface.
#[derive(Debug, Deserialize, utoipa::ToSchema)]
pub struct UpdateApplyRequest {
    /// Mot de passe sudo de l'utilisateur du service, transmis à `sudo -S`.
    pub password: String,
}

/// Installation effectuée, redémarrage en cours.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct UpdateApplied {
    /// Le service utilisateur redémarre juste après la réponse.
    pub restarting: bool,
}

fn install_target() -> PathBuf {
    std::env::var("PIONDES_UPDATE_TARGET")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/usr/local/bin/piondes"))
}

/// `sudo -S -k install …` ; PIONDES_UPDATE_SUDO vide (tests) : `install`
/// appelé directement, sans sudo ni mot de passe.
fn install_command(source: &std::path::Path, target: &std::path::Path) -> tokio::process::Command {
    let mut command = match std::env::var("PIONDES_UPDATE_SUDO") {
        Ok(prefix) if prefix.is_empty() => tokio::process::Command::new("install"),
        _ => {
            let mut command = tokio::process::Command::new("sudo");
            command.arg("-S").arg("-k").arg("-p").arg("").arg("install");
            command
        }
    };
    command.arg("-m").arg("0755").arg(source).arg(target);
    command
}

/// Redémarre le service utilisateur juste après l'envoi de la réponse :
/// la commande part d'une tâche détachée, `systemctl` transmet l'ordre au
/// gestionnaire avant que l'arrêt du service ne tue le groupe.
fn schedule_restart() {
    if std::env::var("PIONDES_UPDATE_RESTART") == Ok(String::new()) {
        return;
    }
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        let _ = tokio::process::Command::new("systemctl")
            .args(["--user", "restart", "piondes"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    });
}

#[utoipa::path(
    post,
    path = "/api/system/update/apply",
    tag = "système",
    description = "Installe le binaire téléchargé (sudo, mot de passe fourni) puis redémarre le service — la réponse 202 part avant le redémarrage.",
    request_body = UpdateApplyRequest,
    responses(
        (status = 202, description = "Installation réussie, redémarrage en cours", body = UpdateApplied),
        (status = 503, description = "Binaire absent (téléchargez d'abord) ou mot de passe incorrect")
    )
)]
pub(crate) async fn update_apply(
    Json(request): Json<UpdateApplyRequest>,
) -> Result<(StatusCode, Json<UpdateApplied>), ApiError> {
    let source = download_dir().join("piondes");
    if !source.exists() {
        return Err(ApiError::Unavailable(String::from(
            "aucune mise à jour téléchargée : lancez d'abord le téléchargement",
        )));
    }
    let target = install_target();

    let mut child = install_command(&source, &target)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| ApiError::Unavailable(format!("lancement de l'installation : {err}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        // Le mot de passe ne doit se retrouver nulle part ailleurs :
        // ni dans les logs, ni dans un message d'erreur.
        let _ = stdin
            .write_all(format!("{}\n", request.password).as_bytes())
            .await;
        drop(stdin);
    }
    let output = child
        .wait_with_output()
        .await
        .map_err(|err| ApiError::Unavailable(format!("installation : {err}")))?;
    if !output.status.success() {
        tracing::warn!("installation de la mise à jour refusée (sudo)");
        return Err(ApiError::Unavailable(String::from(
            "installation impossible : mot de passe sudo incorrect ?",
        )));
    }
    tracing::info!("mise à jour installée dans {}", target.display());
    schedule_restart();
    Ok((
        StatusCode::ACCEPTED,
        Json(UpdateApplied { restarting: true }),
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use crate::api::tests::OneShotExt;

    /// Les surcharges d'environnement sont globales : les tests de ce
    /// module les utilisent sans se marcher dessus.
    static ENV: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

    fn unique_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "piondes-update-test-{pid}-{label}",
            pid = std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("répertoire de test");
        dir
    }

    #[tokio::test]
    async fn update_check_compares_against_mock_release() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("port libre");
        let addr = listener.local_addr().expect("adresse");
        let mock = axum::Router::new().route(
            "/repos/piondes/piondes-app/releases/latest",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!({
                    "tag_name": "v99.0.0",
                    "assets": [
                        {"name": "piondes-99.0.0-aarch64", "browser_download_url": "http://127.0.0.1:1/aarch64"},
                        {"name": "piondes-99.0.0-armv7", "browser_download_url": "http://127.0.0.1:1/armv7"}
                    ]
                }))
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        });

        let guard = ENV.lock().await;
        std::env::set_var("PIONDES_UPDATE_API", format!("http://{addr}"));
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);

        let response = app.oneshot_get("/api/system/update").await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let status: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(status["current"], env!("CARGO_PKG_VERSION"));
        assert_eq!(status["latest"], "99.0.0");
        assert_eq!(status["available"], true);
        assert_eq!(status["detail"], serde_json::Value::Null);
        // L'asset n'est proposé que pour les architectures de release.
        let arch_supported = matches!(std::env::consts::ARCH, "aarch64" | "arm");
        assert_eq!(
            status["asset"].is_string(),
            arch_supported,
            "asset = {:?}",
            status["asset"]
        );

        std::env::remove_var("PIONDES_UPDATE_API");
        drop(guard);
    }

    #[tokio::test]
    async fn update_check_unreachable_reports_detail() {
        let guard = ENV.lock().await;
        std::env::set_var("PIONDES_UPDATE_API", "http://127.0.0.1:1");
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);

        let response = app.oneshot_get("/api/system/update").await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let status: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(status["available"], false);
        assert!(status["detail"]
            .as_str()
            .unwrap_or("")
            .contains("vérification impossible"));

        std::env::remove_var("PIONDES_UPDATE_API");
        drop(guard);
    }

    #[tokio::test]
    async fn update_apply_installs_downloaded_binary() {
        let guard = ENV.lock().await;
        let dir = unique_dir("apply");
        std::fs::write(dir.join("piondes"), b"nouveau-binaire").expect("binaire de test");

        std::env::set_var("PIONDES_UPDATE_DIR", &dir);
        std::env::set_var("PIONDES_UPDATE_TARGET", dir.join("cible"));
        // Sans sudo ni redémarrage : le test valide l'installation à plat.
        std::env::set_var("PIONDES_UPDATE_SUDO", "");
        std::env::set_var("PIONDES_UPDATE_RESTART", "");

        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);
        let response = app
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/update/apply",
                &serde_json::json!({ "password": "peu-importe" }),
            )
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);

        let installed = std::fs::read(dir.join("cible")).expect("binaire installé");
        assert_eq!(installed, b"nouveau-binaire");
        let mode = std::fs::metadata(dir.join("cible"))
            .expect("métadonnées")
            .permissions();
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(mode.mode() & 0o777, 0o755);
        }

        std::env::remove_var("PIONDES_UPDATE_DIR");
        std::env::remove_var("PIONDES_UPDATE_TARGET");
        std::env::remove_var("PIONDES_UPDATE_SUDO");
        std::env::remove_var("PIONDES_UPDATE_RESTART");
        drop(guard);
    }

    #[tokio::test]
    async fn update_apply_without_download_is_rejected() {
        let guard = ENV.lock().await;
        std::env::set_var("PIONDES_UPDATE_DIR", unique_dir("absent"));
        std::env::set_var("PIONDES_UPDATE_SUDO", "");
        std::env::set_var("PIONDES_UPDATE_RESTART", "");

        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);
        let response = app
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/update/apply",
                &serde_json::json!({ "password": "x" }),
            )
            .await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );

        std::env::remove_var("PIONDES_UPDATE_DIR");
        std::env::remove_var("PIONDES_UPDATE_SUDO");
        std::env::remove_var("PIONDES_UPDATE_RESTART");
        drop(guard);
    }
}
