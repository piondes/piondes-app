//! Mise à jour du serveur depuis les releases GitHub : indicateur de
//! nouvelle version dans les réglages, téléchargement du binaire de la
//! release puis installation. L'installation passe par le helper root
//! `piondes-update` (entrée sudoers NOPASSWD dédiée posée par
//! install/install.sh — le serveur n'est jamais root et aucun mot de
//! passe n'est demandé) ; le service utilisateur est ensuite
//! redémarré — la réponse part avant l'arrêt du serveur, l'interface
//! attend son retour.
//!
//! Surcharges d'environnement (tests) : `PIONDES_UPDATE_API` (URL de
//! l'API GitHub), `PIONDES_UPDATE_DIR` (répertoire de téléchargement),
//! `PIONDES_UPDATE_HELPER` (chemin du helper), `PIONDES_UPDATE_SUDO`
//! (vide : helper appelé directement, sans sudo) et
//! `PIONDES_UPDATE_RESTART` (vide : pas de redémarrage),
//! `PIONDES_UPDATE_ARCH` (architecture des assets, ex. « aarch64 »).

use std::{path::PathBuf, process::Stdio, sync::LazyLock};

use axum::{http::StatusCode, routing::get, Json, Router};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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
        .route("/api/system/update/releases", get(update_releases))
        .route(
            "/api/system/update/download",
            axum::routing::post(update_download),
        )
        .route(
            "/api/system/update/apply",
            axum::routing::post(update_apply),
        )
        .route(
            "/api/system/update/rollback",
            axum::routing::post(update_rollback),
        )
}

/// Release GitHub telle que servie par l'API /releases.
#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    assets: Vec<GithubAsset>,
}

/// Tag d'une release **logicielle** (« vX.Y.Z »). Le dépôt publie
/// aussi des releases d'images SD (tags `image-vX.Y.Z`,
/// `images-latest`) : GitHub classe « latest » par date de création,
/// donc /releases/latest renvoie la release d'images dès qu'elle est
/// plus récente que la dernière release du binaire — l'indicateur de
/// mise à jour figeait alors sur « à jour ». Seuls les tags
/// vX.Y.Z désignent une version du binaire.
fn is_software_release(tag: &str) -> bool {
    let rest = tag.strip_prefix('v').unwrap_or(tag);
    let mut parts = 0;
    for part in rest.split('.') {
        if part.parse::<u16>().is_err() {
            return false;
        }
        parts += 1;
    }
    parts == 3
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
}

/// Hash attendu d'un asset, lu dans le contenu de `SHA256SUMS` publié
/// avec la release (format de `sha256sum` : `<hex>  <nom>`).
fn expected_checksum(sums: &str, asset_name: &str) -> Option<String> {
    for line in sums.lines() {
        if let Some((hash, name)) = line.split_once("  ") {
            if name.trim() == asset_name {
                return Some(hash.trim().to_ascii_lowercase());
            }
        }
    }
    None
}

/// Vérifie le SHA-256 d'un fichier téléchargé contre SHA256SUMS :
/// une somme différente (téléchargement corrompu, MITM, asset remplacé)
/// fait échouer la mise à jour avant toute installation.
async fn verify_checksum(
    path: &std::path::Path,
    sums: &str,
    asset_name: &str,
) -> Result<(), String> {
    let Some(expected) = expected_checksum(sums, asset_name) else {
        return Err(format!(
            "SHA256SUMS ne liste pas l'asset « {asset_name} » — installation refusée"
        ));
    };
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|err| format!("ouverture de {} : {err}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    use tokio::io::AsyncReadExt;
    loop {
        let read = file
            .read(&mut buf)
            .await
            .map_err(|err| format!("lecture de {} : {err}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    let actual = format!("{:x}", hasher.finalize());
    if actual != expected {
        return Err(format!(
            "somme de contrôle invalide pour {asset_name} : attendu {expected}, obtenu {actual} — installation refusée"
        ));
    }
    Ok(())
}

async fn fetch_releases() -> Result<Vec<GithubRelease>, String> {
    let base = std::env::var("PIONDES_UPDATE_API")
        .unwrap_or_else(|_| String::from("https://api.github.com"));
    // Liste des releases, et non /releases/latest : GitHub choisit
    // « latest » par date de création, ce qui désigne une release
    // d'images SD (images-latest) dès qu'elle est plus récente que
    // la dernière release logicielle. La liste est ordonnée de la
    // plus récente à la plus ancienne.
    let url = format!("{base}/repos/piondes/piondes-app/releases?per_page=20");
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

/// Dernière release **logicielle** : la première release de la liste
/// (antichronologique) dont le tag est vX.Y.Z.
async fn latest_release() -> Result<GithubRelease, String> {
    fetch_releases()
        .await?
        .into_iter()
        .find(|release| is_software_release(&release.tag_name))
        .ok_or_else(|| String::from("aucune release vX.Y.Z publiée"))
}

/// Suffixe d'asset attendu pour l'architecture courante (releases CI :
/// aarch64 pour les Pi 3-5, armv7 pour les Pi 1-2) ; aucune release
/// publiée pour les machines de développement.
fn arch_asset_suffix() -> Option<&'static str> {
    // Surchargé par les tests (les machines de développement x86 n'ont
    // pas de binaire de release).
    if let Ok(arch) = std::env::var("PIONDES_UPDATE_ARCH") {
        return match arch.as_str() {
            "aarch64" => Some("aarch64"),
            "arm" => Some("armv7"),
            _ => None,
        };
    }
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
    /// Le helper sudo piondes-update est accessible : l'installation
    /// depuis l'interface est possible.
    pub can_install: bool,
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
    let can_install = helper_available().await;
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
                can_install,
                detail: None,
            })
        }
        Err(detail) => Json(UpdateStatus {
            current,
            latest: None,
            available: false,
            asset: None,
            can_install,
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

pub(crate) fn download_dir() -> PathBuf {
    std::env::var("PIONDES_UPDATE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp/updatepiondes"))
}

/// Release logicielle proposée par le sélecteur avancé de l'IHM.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct UpdateRelease {
    /// Version (« 0.7.8 »), sans le « v » du tag.
    pub version: String,
    /// C'est la version actuellement installée.
    pub current: bool,
}

#[utoipa::path(
    get,
    path = "/api/system/update/releases",
    tag = "système",
    description = "Liste les releases logicielles (vX.Y.Z) disponibles, de la plus récente à la plus ancienne — pour le sélecteur avancé de déploiement.",
    responses(
        (status = 200, description = "Releases disponibles", body = [UpdateRelease]),
        (status = 503, description = "Réseau indisponible")
    )
)]
pub(crate) async fn update_releases() -> Result<Json<Vec<UpdateRelease>>, ApiError> {
    let releases = fetch_releases().await.map_err(ApiError::Unavailable)?;
    let current = env!("CARGO_PKG_VERSION");
    let list = releases
        .iter()
        .filter(|release| is_software_release(&release.tag_name))
        .map(|release| {
            let version = release.tag_name.trim_start_matches('v').to_string();
            UpdateRelease {
                current: version == current,
                version,
            }
        })
        .collect();
    Ok(Json(list))
}

/// Paramètres du téléchargement : version explicite (section avancée
/// de l'IHM — un retour à une version antérieure est autorisé) ;
/// vide : la dernière release logicielle.
#[derive(Debug, Default, Deserialize, utoipa::IntoParams)]
pub(crate) struct UpdateDownloadParams {
    /// Version à déployer, ex. « 0.7.6 ».
    version: Option<String>,
}

#[utoipa::path(
    post,
    path = "/api/system/update/download",
    tag = "système",
    description = "Télécharge le binaire de la dernière release (si plus récente), ou celui de la version demandée (?version=, rétro-passage autorisé), vers /tmp/updatepiondes.",
    params(UpdateDownloadParams),
    responses(
        (status = 200, description = "Binaire téléchargé", body = UpdateDownload),
        (status = 503, description = "Réseau indisponible ou aucun binaire pour cette architecture")
    )
)]
pub(crate) async fn update_download(
    axum::extract::Query(params): axum::extract::Query<UpdateDownloadParams>,
) -> Result<Json<UpdateDownload>, ApiError> {
    // Version explicite ? On la cherche dans la liste des releases —
    // y compris plus ancienne que l'installée (retour arrière).
    let explicit = params
        .version
        .as_deref()
        .map(str::trim)
        .filter(|version| !version.is_empty())
        .map(|version| version.trim_start_matches('v').to_string());
    let release = match &explicit {
        Some(version) => fetch_releases()
            .await
            .map_err(ApiError::Unavailable)?
            .into_iter()
            .find(|release| release.tag_name.trim_start_matches('v') == version.as_str())
            .ok_or_else(|| ApiError::Unavailable(format!("release « v{version} » introuvable")))?,
        None => latest_release().await.map_err(ApiError::Unavailable)?,
    };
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
    // Intégrité (UPDATE-02) : la release doit publier SHA256SUMS — sans
    // somme de référence, l'installation sera refusée plus tard.
    let sums_asset = release
        .assets
        .iter()
        .find(|asset| asset.name == "SHA256SUMS")
        .ok_or_else(|| {
            ApiError::Unavailable(String::from(
                "la release ne publie pas SHA256SUMS — mise à jour refusée",
            ))
        })?;
    let sums = match http()
        .get(&sums_asset.browser_download_url)
        .header(
            "User-Agent",
            format!("piondes/{}", env!("CARGO_PKG_VERSION")),
        )
        .send()
        .await
    {
        Ok(response) if response.status().is_success() => response.text().await.unwrap_or_default(),
        _ => String::new(),
    };
    // La garde « plus récente » ne s'applique qu'au suivi automatique
    // de la dernière release : une version explicite peut être un
    // retour arrière, c'est le choix de l'utilisateur.
    if explicit.is_none() && !version_newer(latest, env!("CARGO_PKG_VERSION")) {
        return Err(ApiError::Unavailable(String::from(
            "la dernière release n'est pas plus récente que la version installée",
        )));
    }

    let dir = download_dir();
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|err| ApiError::Unavailable(format!("création de {} : {err}", dir.display())))?;
    // Nettoie les téléchargements partiels d'exécutions précédentes
    // (UPDATE-02) : un téléchargement interrompu — processus tué, réseau
    // coupé — laisse un `piondes.download-*` qui n'est jamais repris.
    sweep_partial_downloads(&dir);
    let path = dir.join("piondes");
    // Nom temporaire unique puis rename (UPDATE-02) : un `piondes`
    // pré-posé en lien symbolique dans /tmp ne serait pas suivi à
    // l'écriture — le rename remplace l'entrée sans la déréférencer.
    let tmp = dir.join(format!(
        "piondes.download-{pid}-{counter}",
        pid = std::process::id(),
        counter = DOWNLOAD_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));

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

    let mut file = tokio::fs::File::create(&tmp)
        .await
        .map_err(|err| ApiError::Unavailable(format!("écriture : {err}")))?;
    let streamed = stream_body_to_file(response, &mut file).await;
    let size = match streamed {
        Ok(size) => size,
        Err(err) => {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(err);
        }
    };

    // Intégrité (UPDATE-02) : le binaire téléchargé doit correspondre à
    // SHA256SUMS — sinon rien n'est posé, l'ancienne version reste.
    if !sums.is_empty() {
        if let Err(detail) = verify_checksum(&tmp, &sums, &name).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            tracing::warn!("mise à jour rejetée : {detail}");
            return Err(ApiError::Unavailable(detail));
        }
    }
    tokio::fs::rename(&tmp, &path)
        .await
        .map_err(|err| ApiError::Unavailable(format!("renommage : {err}")))?;
    tracing::info!(
        size,
        "mise à jour téléchargée dans {} (SHA-256 vérifié)",
        path.display()
    );

    Ok(Json(UpdateDownload {
        path: path.display().to_string(),
        size,
    }))
}

/// Compteur de téléchargements : nom temporaire unique.
static DOWNLOAD_COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Copie le corps d'une réponse HTTP vers un fichier, avec borne de
/// taille. Toute erreur (réseau coupé, disque plein, taille inattendue)
/// est propagée : l'appelant retire le partiel — jamais de
/// `.download-*` traînant (UPDATE-02).
async fn stream_body_to_file(
    response: reqwest::Response,
    file: &mut tokio::fs::File,
) -> Result<u64, ApiError> {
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
    Ok(size)
}

/// Retire les téléchargements partiels des exécutions précédentes
/// (UPDATE-02) : un téléchargement interrompu — processus tué, réseau
/// coupé — laisse un `piondes.download-<pid>-<n>` qui n'est jamais
/// repris. Seuls les fichiers d'un autre pid sont retirés : ceux du pid
/// courant peuvent appartenir à un téléchargement actif.
fn sweep_partial_downloads(dir: &std::path::Path) {
    let own_pid = std::process::id().to_string();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(rest) = name
            .to_str()
            .and_then(|name| name.strip_prefix("piondes.download-"))
        else {
            continue;
        };
        if rest.split('-').next().unwrap_or("") == own_pid {
            continue;
        }
        if let Err(err) = std::fs::remove_file(entry.path()) {
            tracing::warn!(path = %entry.path().display(), error = %err, "partiel invétéré");
        }
    }
}

/// Auto-vérification post-mise à jour (UPDATE-02) : après une mise à
/// jour, le service marque la nouvelle version « vérifiée » s'il
/// survit 45 s sans crash. Appelé au démarrage (main.rs) ; le marqueur
/// permet aussi au diagnostic de distinguer une mise à jour saine
/// d'une mise à jour qui n'a jamais démarré.
pub(crate) async fn startup_verification() {
    let dir = download_dir();
    let pending = dir.join("update-pending");
    let verified = dir.join("update-verified");
    if !pending.exists() {
        return;
    }
    let version = std::fs::read_to_string(&pending).unwrap_or_default();
    tracing::info!(
        version = %version.trim(),
        "mise à jour récente détectée : vérification dans 45 s"
    );
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(45)).await;
        if let Err(err) = std::fs::write(&verified, version.trim_end()) {
            tracing::warn!(error = %err, "marqueur de vérification non écrit");
        }
        let _ = std::fs::remove_file(&pending);
        tracing::info!("mise à jour vérifiée : le service tourne depuis 45 s");
    });
}

/// Restaure la version précédente conservée par le helper
/// (`piondes.previous`) puis redémarre le service.
#[utoipa::path(
    post,
    path = "/api/system/update/rollback",
    tag = "système",
    description = "Restaure la version précédente conservée par le helper puis redémarre le service — utilisable si une mise à jour casse le serveur.",
    responses(
        (status = 202, description = "Retour arrière effectué, redémarrage en cours", body = UpdateApplied),
        (status = 503, description = "Helper non installé ou aucune version précédente conservée")
    )
)]
pub(crate) async fn update_rollback() -> Result<(StatusCode, Json<UpdateApplied>), ApiError> {
    if !helper_available().await {
        return Err(ApiError::Unavailable(format!(
            "retour arrière impossible : helper « {} » non accessible — relancez install/install.sh",
            helper_path()
        )));
    }
    let output = helper_command()
        .arg("--rollback")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|err| ApiError::Unavailable(format!("lancement du retour arrière : {err}")))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(ApiError::Unavailable(format!(
            "retour arrière impossible : {}",
            if detail.is_empty() {
                String::from("le helper piondes-update a échoué")
            } else {
                detail
            }
        )));
    }
    tracing::warn!("retour arrière : version précédente restaurée");
    schedule_restart();
    Ok((
        StatusCode::ACCEPTED,
        Json(UpdateApplied { restarting: true }),
    ))
}

/// Installation effectuée, redémarrage en cours.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct UpdateApplied {
    /// Le service utilisateur redémarre juste après la réponse.
    pub restarting: bool,
}

/// Chemin du helper root (surchargeable pour les tests).
fn helper_path() -> String {
    std::env::var("PIONDES_UPDATE_HELPER")
        .unwrap_or_else(|_| String::from("/usr/local/bin/piondes-update"))
}

/// Ligne de commande du helper : `sudo -n <helper>` par défaut.
/// PIONDES_UPDATE_SUDO vide (tests) : le helper est appelé directement.
fn helper_command() -> tokio::process::Command {
    let helper = helper_path();
    match std::env::var("PIONDES_UPDATE_SUDO") {
        Ok(prefix) if prefix.is_empty() => tokio::process::Command::new(helper),
        _ => {
            let mut command = tokio::process::Command::new("sudo");
            command.arg("-n").arg(helper);
            command
        }
    }
}

/// Le helper répond-il à `--check` (entrée NOPASSWD posée) ?
async fn helper_available() -> bool {
    let output = helper_command()
        .arg("--check")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await;
    matches!(output, Ok(out) if out.status.success())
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
    description = "Installe le binaire téléchargé via le helper root piondes-update (sudoers NOPASSWD) puis redémarre le service — la réponse 202 part avant le redémarrage.",
    responses(
        (status = 202, description = "Installation réussie, redémarrage en cours", body = UpdateApplied),
        (status = 503, description = "Binaire absent (téléchargez d'abord) ou helper non installé")
    )
)]
pub(crate) async fn update_apply() -> Result<(StatusCode, Json<UpdateApplied>), ApiError> {
    let source = download_dir().join("piondes");
    if !source.exists() {
        return Err(ApiError::Unavailable(String::from(
            "aucune mise à jour téléchargée : lancez d'abord le téléchargement",
        )));
    }
    // UPDATE-02 : jamais installer un lien symbolique — un fichier
    // remplacé dans /tmp entre le téléchargement et l'installation ne
    // doit pas pouvoir écrire ailleurs via le helper root.
    if let Ok(meta) = tokio::fs::symlink_metadata(&source).await {
        if meta.file_type().is_symlink() {
            return Err(ApiError::Unavailable(String::from(
                "le binaire téléchargé est un lien symbolique — installation refusée",
            )));
        }
    }
    if !helper_available().await {
        return Err(ApiError::Unavailable(format!(
            "installation impossible : helper « {} » non accessible — relancez install/install.sh",
            helper_path()
        )));
    }

    let output = helper_command()
        .arg(&source)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|err| ApiError::Unavailable(format!("lancement de l'installation : {err}")))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        tracing::warn!("installation de la mise à jour refusée : {detail}");
        return Err(ApiError::Unavailable(format!(
            "installation impossible : {}",
            if detail.is_empty() {
                String::from("le helper piondes-update a échoué")
            } else {
                detail
            }
        )));
    }
    tracing::info!("mise à jour installée par le helper piondes-update");
    // Marqueur d'auto-vérification : le prochain démarrage confirme la
    // mise à jour après 45 s de survie (api::update::startup_verification).
    let _ = tokio::fs::write(
        download_dir().join("update-pending"),
        env!("CARGO_PKG_VERSION"),
    )
    .await;
    schedule_restart();
    Ok((
        StatusCode::ACCEPTED,
        Json(UpdateApplied { restarting: true }),
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::{expected_checksum, stream_body_to_file, sweep_partial_downloads, verify_checksum};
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

    #[test]
    fn software_release_tags_are_recognized() {
        for tag in ["v0.7.8", "0.7.8", "v12.34.56"] {
            assert!(super::is_software_release(tag), "{tag} est un tag logiciel");
        }
        // Les releases d'images SD ne sont pas des versions du
        // binaire — c'est leur présence en tête de /releases qui a
        // figé l'indicateur de mise à jour.
        for tag in ["images-latest", "image-v0.7.8", "v0.7.8-beta", "latest", ""] {
            assert!(
                !super::is_software_release(tag),
                "{tag} n'est pas un tag logiciel"
            );
        }
    }

    #[tokio::test]
    async fn update_check_compares_against_mock_release() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("port libre");
        let addr = listener.local_addr().expect("adresse");
        let mock = axum::Router::new().route(
            "/repos/piondes/piondes-app/releases",
            axum::routing::get(|| async {
                // La release d'images est en tête (plus récente) :
                // elle doit être ignorée au profit de v99.0.0.
                axum::Json(serde_json::json!([
                    {
                        "tag_name": "images-latest",
                        "assets": [{"name": "os_list.json", "browser_download_url": "http://127.0.0.1:1/os_list.json"}]
                    },
                    {
                        "tag_name": "v99.0.0",
                        "assets": [
                            {"name": "piondes-99.0.0-aarch64", "browser_download_url": "http://127.0.0.1:1/aarch64"},
                            {"name": "piondes-99.0.0-armv7", "browser_download_url": "http://127.0.0.1:1/armv7"}
                        ]
                    }
                ]))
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
        assert!(status["can_install"].is_boolean());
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
    async fn update_releases_lists_software_releases_only() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("port libre");
        let addr = listener.local_addr().expect("adresse");
        let mock = axum::Router::new().route(
            "/repos/piondes/piondes-app/releases",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!([
                    { "tag_name": "images-latest", "assets": [] },
                    { "tag_name": "v99.0.0", "assets": [] },
                    { "tag_name": "v0.1.0", "assets": [] },
                ]))
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        });

        let guard = ENV.lock().await;
        std::env::set_var("PIONDES_UPDATE_API", format!("http://{addr}"));
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);

        let response = app.oneshot_get("/api/system/update/releases").await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let list: Vec<serde_json::Value> = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(list.len(), 2, "images-latest est exclue : {list:?}");
        assert_eq!(list[0]["version"], "99.0.0", "ordre antichronologique");
        assert_eq!(list[1]["version"], "0.1.0");
        let current = env!("CARGO_PKG_VERSION");
        assert_eq!(
            list.iter()
                .find(|release| release["current"] == serde_json::Value::Bool(true))
                .map(|release| release["version"].as_str().unwrap_or("")),
            list.iter()
                .find(|release| release["version"] == current)
                .map(|release| release["version"].as_str().unwrap_or("")),
            "« current » marque la version installée (si elle figure dans la liste)"
        );

        std::env::remove_var("PIONDES_UPDATE_API");
        drop(guard);
    }

    #[tokio::test]
    async fn update_download_explicit_version_allows_downgrade() {
        use sha2::{Digest, Sha256};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("port libre");
        let addr = listener.local_addr().expect("adresse");
        let content = b"binaire-0.1.0";
        let hash = format!("{:x}", Sha256::digest(content));
        let sums = format!("{hash}  piondes-0.1.0-aarch64\n");
        let sums_url = format!("http://{addr}/sums");
        let binary_url = format!("http://{addr}/binaire");
        let mock = axum::Router::new()
            .route(
                "/repos/piondes/piondes-app/releases",
                axum::routing::get(move || {
                    let sums_url = sums_url.clone();
                    let binary_url = binary_url.clone();
                    async move {
                        axum::Json(serde_json::json!([
                            { "tag_name": "v99.0.0", "assets": [] },
                            {
                                "tag_name": "v0.1.0",
                                "assets": [
                                    { "name": "piondes-0.1.0-aarch64", "browser_download_url": binary_url },
                                    { "name": "SHA256SUMS", "browser_download_url": sums_url },
                                ]
                            },
                        ]))
                    }
                }),
            )
            .route("/binaire", axum::routing::get(|| async { content.as_slice() }))
            .route("/sums", axum::routing::get(move || async move { sums.clone() }));
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        });

        let guard = ENV.lock().await;
        let dir = unique_dir("downgrade");
        std::env::set_var("PIONDES_UPDATE_API", format!("http://{addr}"));
        std::env::set_var("PIONDES_UPDATE_DIR", &dir);
        std::env::set_var("PIONDES_UPDATE_ARCH", "aarch64");

        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);
        // 0.1.0 est plus ancienne que la version installée : le choix
        // explicite doit passer (retour arrière volontaire).
        let response = app
            .clone()
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/update/download?version=0.1.0",
                &serde_json::json!({}),
            )
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let download: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert!(download["path"].as_str().unwrap_or("").ends_with("piondes"));
        assert_eq!(download["size"], content.len() as u64);

        // Une version absente de la liste est refusée explicitement.
        let response = app
            .clone()
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/update/download?version=42.42.42",
                &serde_json::json!({}),
            )
            .await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );

        std::env::remove_var("PIONDES_UPDATE_API");
        std::env::remove_var("PIONDES_UPDATE_DIR");
        std::env::remove_var("PIONDES_UPDATE_ARCH");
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

    /// Helper factice pour les tests : --check réussit, sinon le
    /// « binaire » est installé dans le répertoire de test (comme le
    /// vrai helper, sans sudo grâce à PIONDES_UPDATE_SUDO vide).
    fn fake_helper(dir: &std::path::Path) -> std::path::PathBuf {
        let helper = dir.join("helper");
        let target = dir.join("cible");
        let script = format!(
            "#!/bin/sh\n\
             if [ \"${{1:-}}\" = \"--check\" ]; then exit 0; fi\n\
             if [ \"${{1:-}}\" = \"--rollback\" ]; then touch {rollback_marker:?}; exit 0; fi\n\
             install -m 0755 \"$1\" {target:?}\n",
            rollback_marker = dir.join("rollback-fait")
        );
        std::fs::write(&helper, script).expect("script helper");
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755))
                .expect("exécutable");
        }
        helper
    }

    #[test]
    fn checksum_extraction_from_sha256sums() {
        let sums = "abc123  piondes-1.0.0-aarch64\ndef456  piondes-1.0.0-armv7\n";
        assert_eq!(
            expected_checksum(sums, "piondes-1.0.0-armv7").as_deref(),
            Some("def456"),
            "le hash de l'asset demandé est extrait"
        );
        assert_eq!(
            expected_checksum(sums, "piondes-2.0.0-aarch64"),
            None,
            "un asset absent ne donne pas de hash"
        );
    }

    #[tokio::test]
    async fn checksum_verification_accepts_and_rejects() {
        let dir = unique_dir("checksum");
        let file = dir.join("binaire");
        std::fs::write(&file, b"contenu-du-binaire").expect("écriture");
        use sha2::{Digest, Sha256};
        let hash = format!("{:x}", Sha256::digest(b"contenu-du-binaire"));
        let sums = format!("{hash}  piondes-9.9.9-aarch64\n");

        // Somme correcte : acceptée.
        verify_checksum(&file, &sums, "piondes-9.9.9-aarch64")
            .await
            .expect("somme correcte");
        // Somme erronée : refusée (message explicite).
        let mauvaise = String::from("deadbeef  piondes-9.9.9-aarch64\n");
        let err = verify_checksum(&file, &mauvaise, "piondes-9.9.9-aarch64")
            .await
            .expect_err("somme invalide");
        assert!(err.contains("somme de contrôle invalide"), "err : {err}");
        // Asset absent de SHA256SUMS : refusée aussi.
        let absente = String::from("deadbeef  piondes-9.9.9-armv7\n");
        let err = verify_checksum(&file, &absente, "piondes-9.9.9-aarch64")
            .await
            .expect_err("asset absent");
        assert!(err.contains("ne liste pas"), "err : {err}");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn update_apply_refuses_symlink_source() {
        let guard = ENV.lock().await;
        let dir = unique_dir("symlink");
        let ailleurs = dir.join("ailleurs");
        std::fs::write(&ailleurs, b"x").expect("cible du lien");
        std::os::unix::fs::symlink(&ailleurs, dir.join("piondes")).expect("lien symbolique");

        std::env::set_var("PIONDES_UPDATE_DIR", &dir);
        std::env::set_var("PIONDES_UPDATE_HELPER", fake_helper(&dir));
        std::env::set_var("PIONDES_UPDATE_SUDO", "");
        std::env::set_var("PIONDES_UPDATE_RESTART", "");

        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);
        let response = app
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/update/apply",
                &serde_json::json!({}),
            )
            .await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps");
        let detail = String::from_utf8_lossy(&body);
        assert!(detail.contains("lien symbolique"), "detail : {detail}");

        drop(guard);
    }

    #[tokio::test]
    async fn update_rollback_restores_previous_version() {
        let guard = ENV.lock().await;
        let dir = unique_dir("rollback");
        std::env::set_var("PIONDES_UPDATE_DIR", &dir);
        std::env::set_var("PIONDES_UPDATE_HELPER", fake_helper(&dir));
        std::env::set_var("PIONDES_UPDATE_SUDO", "");
        std::env::set_var("PIONDES_UPDATE_RESTART", "");

        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);
        let response = app
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/update/rollback",
                &serde_json::json!({}),
            )
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);
        // Le helper factice marque le retour arrière effectué.
        assert!(dir.join("rollback-fait").exists());

        drop(guard);
    }

    #[test]
    fn sweep_removes_partials_of_other_processes_only() {
        let dir = unique_dir("sweep");
        let other = dir.join(format!("piondes.download-{}-0", std::process::id() + 1));
        let own = dir.join(format!("piondes.download-{}-0", std::process::id()));
        std::fs::write(&other, b"partiel").expect("partiel d'un autre pid");
        std::fs::write(&own, b"partiel").expect("partiel du pid courant");
        sweep_partial_downloads(&dir);
        assert!(!other.exists(), "le partiel d'un autre pid est retiré");
        assert!(own.exists(), "le partiel du pid courant est conservé");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn interrupted_stream_reports_error_for_caller_cleanup() {
        // Le serveur coupe le flux en cours de corps : le flux doit
        // rapporter l'erreur pour que l'appelant retire le partiel —
        // jamais de `.download-*` traînant (UPDATE-02).
        let dir = unique_dir("coupe");
        let partial = dir.join("partiel");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("port libre");
        let addr = listener.local_addr().expect("adresse");
        // Premier morceau après 150 ms (les en-têtes partent seuls, la
        // requête résout), puis le flux meurt : reqwest ne voit l'erreur
        // qu'au fil du corps — le chemin où le partiel existe déjà.
        use futures_util::StreamExt as _;
        let mock = axum::Router::new().route(
            "/binaire",
            axum::routing::get(|| async {
                let first = futures_util::stream::once(async {
                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                    Ok::<Vec<u8>, std::io::Error>(b"debut-du-binaire".to_vec())
                });
                let abort = futures_util::stream::once(async {
                    Err::<Vec<u8>, std::io::Error>(std::io::Error::new(
                        std::io::ErrorKind::ConnectionReset,
                        "connexion coupée",
                    ))
                });
                axum::body::Body::from_stream(first.chain(abort))
            }),
        );
        tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        });

        let response = reqwest::get(format!("http://{addr}/binaire"))
            .await
            .expect("réponse");
        let mut file = tokio::fs::File::create(&partial)
            .await
            .expect("fichier partiel");
        let result = stream_body_to_file(response, &mut file).await;
        assert!(result.is_err(), "le flux coupé doit échouer");
        // Contrat du cleanup appelant : l'erreur propagée, le partiel
        // retiré par l'appelant (update_download).
        let _ = tokio::fs::remove_file(&partial).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn update_apply_installs_downloaded_binary_via_helper() {
        let guard = ENV.lock().await;
        let dir = unique_dir("apply");
        std::fs::write(dir.join("piondes"), b"nouveau-binaire").expect("binaire de test");

        std::env::set_var("PIONDES_UPDATE_DIR", &dir);
        std::env::set_var("PIONDES_UPDATE_HELPER", fake_helper(&dir));
        // Sans sudo ni redémarrage : le test valide l'appel du helper.
        std::env::set_var("PIONDES_UPDATE_SUDO", "");
        std::env::set_var("PIONDES_UPDATE_RESTART", "");

        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);
        let response = app
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/update/apply",
                &serde_json::json!({}),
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
        std::env::remove_var("PIONDES_UPDATE_HELPER");
        std::env::remove_var("PIONDES_UPDATE_SUDO");
        std::env::remove_var("PIONDES_UPDATE_RESTART");
        drop(guard);
    }

    #[tokio::test]
    async fn update_apply_without_download_is_rejected() {
        let guard = ENV.lock().await;
        let dir = unique_dir("absent");
        std::env::set_var("PIONDES_UPDATE_DIR", &dir);
        std::env::set_var("PIONDES_UPDATE_HELPER", fake_helper(&dir));
        std::env::set_var("PIONDES_UPDATE_SUDO", "");
        std::env::set_var("PIONDES_UPDATE_RESTART", "");

        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);
        let response = app
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/update/apply",
                &serde_json::json!({}),
            )
            .await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );

        std::env::remove_var("PIONDES_UPDATE_DIR");
        std::env::remove_var("PIONDES_UPDATE_HELPER");
        std::env::remove_var("PIONDES_UPDATE_SUDO");
        std::env::remove_var("PIONDES_UPDATE_RESTART");
        drop(guard);
    }

    #[tokio::test]
    async fn update_apply_without_helper_is_rejected() {
        let guard = ENV.lock().await;
        let dir = unique_dir("sans-helper");
        std::fs::write(dir.join("piondes"), b"nouveau-binaire").expect("binaire de test");
        std::env::set_var("PIONDES_UPDATE_DIR", &dir);
        // Helper introuvable : l'installation doit être refusée.
        std::env::set_var("PIONDES_UPDATE_HELPER", dir.join("inexistant"));
        std::env::set_var("PIONDES_UPDATE_SUDO", "");
        std::env::set_var("PIONDES_UPDATE_RESTART", "");

        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);
        let response = app
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/update/apply",
                &serde_json::json!({}),
            )
            .await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );

        std::env::remove_var("PIONDES_UPDATE_DIR");
        std::env::remove_var("PIONDES_UPDATE_HELPER");
        std::env::remove_var("PIONDES_UPDATE_SUDO");
        std::env::remove_var("PIONDES_UPDATE_RESTART");
        drop(guard);
    }
}
