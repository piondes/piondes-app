//! Arrêt propre du Pi depuis l'interface : l'utilisateur coupe
//! l'alimentation après extinction logicielle, évitant la corruption de
//! la carte SD. L'action passe par le helper root `piondes-power`
//! (entrée sudoers NOPASSWD dédiée posée par install/install.sh) — le
//! serveur lui-même n'est jamais root.

use std::process::Stdio;

use axum::{http::StatusCode, routing::get, Json, Router};
use serde::Serialize;

use super::ApiError;

pub fn routes() -> Router<crate::api::AppState> {
    Router::new()
        .route(
            "/api/system/poweroff",
            get(poweroff_status).post(poweroff_request),
        )
        .route(
            "/api/system/reboot",
            get(poweroff_status).post(reboot_request),
        )
        .route("/api/system/restart", axum::routing::post(service_restart))
        .route("/api/system/info", get(system_info))
}

/// Identité de la machine hôte, affichée dans les réglages.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct SystemInfo {
    /// Modèle de la carte, lu du device tree
    /// (ex. « Raspberry Pi 5 Model B Rev 1.0 ») ; null hors Raspberry Pi.
    pub model: Option<String>,
    /// Nom d'hôte (identité de l'appareil pour UNDOK et les assistants IA).
    pub hostname: String,
}

/// Modèle du device tree : la valeur se termine par un octet nul.
fn device_tree_model() -> Option<String> {
    for path in [
        "/proc/device-tree/model",
        "/sys/firmware/devicetree/base/model",
    ] {
        if let Ok(bytes) = std::fs::read(path) {
            let model = String::from_utf8_lossy(&bytes)
                .trim_end_matches('\0')
                .trim()
                .to_string();
            if !model.is_empty() {
                return Some(model);
            }
        }
    }
    None
}

#[utoipa::path(
    get,
    path = "/api/system/info",
    tag = "système",
    responses((status = 200, description = "Modèle de la carte et nom d'hôte", body = SystemInfo))
)]
pub(crate) async fn system_info() -> Json<SystemInfo> {
    Json(SystemInfo {
        model: device_tree_model(),
        hostname: crate::fsapi::hostname(),
    })
}

/// Chemin du helper root (surchargeable pour les tests).
fn helper_path() -> String {
    std::env::var("PIONDES_POWER_HELPER")
        .unwrap_or_else(|_| String::from("/usr/local/bin/piondes-power"))
}

/// Ligne de commande de l'arrêt : `sudo -n <helper>` par défaut.
/// PIONDES_POWER_SUDO vide (tests) : le helper est appelé directement.
fn power_command() -> tokio::process::Command {
    let helper = helper_path();
    match std::env::var("PIONDES_POWER_SUDO") {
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
    let output = power_command()
        .arg("--check")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .await;
    matches!(output, Ok(out) if out.status.success())
}

/// Disponibilité de l'arrêt propre, exposée à l'interface (le bouton se
/// masque ou s'explique quand le helper n'est pas installé).
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct PoweroffStatus {
    pub available: bool,
    /// Explication quand l'arrêt est impossible.
    pub detail: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/system/poweroff",
    tag = "système",
    responses((status = 200, description = "L'arrêt propre est-il possible (helper sudo installé) ?", body = PoweroffStatus))
)]
pub(crate) async fn poweroff_status() -> Json<PoweroffStatus> {
    Json(poweroff_status_inner().await)
}

async fn poweroff_status_inner() -> PoweroffStatus {
    if helper_available().await {
        PoweroffStatus {
            available: true,
            detail: None,
        }
    } else {
        PoweroffStatus {
            available: false,
            detail: Some(format!(
                "ni sudo ni le helper « {} » : relancez install/install.sh",
                helper_path()
            )),
        }
    }
}

/// Déclenche l'action (arrêt ou redémarrage de la machine) via le
/// helper root. Le helper rend la main immédiatement : la réponse part
/// avant l'extinction, l'interface affiche ensuite que la machine
/// s'éteint (et perd la connexion).
async fn power_action(
    helper_arg: Option<&str>,
    action_log: &str,
) -> Result<(StatusCode, Json<PoweroffStatus>), ApiError> {
    if !helper_available().await {
        let status = poweroff_status_inner().await;
        return Err(ApiError::Unavailable(
            status
                .detail
                .unwrap_or_else(|| String::from("action indisponible")),
        ));
    }
    let mut command = power_command();
    if let Some(arg) = helper_arg {
        command.arg(arg);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
        .spawn()
        .map_err(|err| ApiError::Unavailable(format!("lancement de l'action : {err}")))?;
    tracing::info!("{action_log} demandé depuis l'interface");
    Ok((
        StatusCode::ACCEPTED,
        Json(PoweroffStatus {
            available: true,
            detail: None,
        }),
    ))
}

#[utoipa::path(
    post,
    path = "/api/system/poweroff",
    tag = "système",
    description = "Éteint le Pi proprement (systemctl poweroff via helper root). Répond 202 avant l'extinction.",
    responses(
        (status = 202, description = "Arrêt déclenché", body = PoweroffStatus),
        (status = 503, description = "Helper absent : relancer install/install.sh")
    )
)]
pub(crate) async fn poweroff_request() -> Result<(StatusCode, Json<PoweroffStatus>), ApiError> {
    power_action(None, "arrêt propre").await
}

/// Le helper installé gère-t-il le redémarrage (`piondes-power reboot`) ?
/// Les versions antérieures ignoraient l'argument et auraient **éteint**
/// la machine : on vérifie le script par lecture (jamais par exécution —
/// un helper ancien exécuterait systemctl poweroff) avant d'exposer
/// l'action.
fn helper_supports_reboot() -> bool {
    match std::fs::read_to_string(helper_path()) {
        Ok(content) => content.contains("reboot"),
        // Illisible (chemin surchargé, binaire) : on ne bloque pas sur
        // cette heuristique, l'appel reste encadré par l'entrée sudoers.
        Err(_) => true,
    }
}

#[utoipa::path(
    post,
    path = "/api/system/reboot",
    tag = "système",
    description = "Redémarre le Pi proprement (systemctl reboot via helper root). Répond 202 avant le redémarrage. Refusé si le helper installé est antérieur au support du redémarrage (relancer install/install.sh).",
    responses(
        (status = 202, description = "Redémarrage déclenché", body = PoweroffStatus),
        (status = 503, description = "Helper absent ou obsolète : relancer install/install.sh")
    )
)]
pub(crate) async fn reboot_request() -> Result<(StatusCode, Json<PoweroffStatus>), ApiError> {
    if !helper_supports_reboot() {
        return Err(ApiError::Unavailable(String::from(
            "le helper piondes-power installé est antérieur au support du redémarrage — \
             relancez install/install.sh",
        )));
    }
    power_action(Some("reboot"), "redémarrage").await
}

/// Redémarrage du service demandé : la réponse 202 part avant que le
/// service ne s'arrête.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct ServiceRestart {
    /// Le redémarrage du service utilisateur est déclenché.
    pub restarting: bool,
}

/// Redémarre le service utilisateur juste après l'envoi de la réponse :
/// la commande part d'une tâche détachée, `systemctl` transmet l'ordre
/// au gestionnaire avant que l'arrêt du service ne tue le groupe.
/// Surchargé pour les tests : `PIONDES_SERVICE_RESTART` vide = pas de
/// redémarrage.
#[utoipa::path(
    post,
    path = "/api/system/restart",
    tag = "système",
    description = "Redémarre le service utilisateur piondes (sans toucher au Pi) — la réponse 202 part avant l'arrêt.",
    responses((status = 202, description = "Redémarrage du service déclenché", body = ServiceRestart))
)]
pub(crate) async fn service_restart() -> (StatusCode, Json<ServiceRestart>) {
    if std::env::var("PIONDES_SERVICE_RESTART") != Ok(String::new()) {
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
    tracing::info!("redémarrage du service demandé depuis l'interface");
    (
        StatusCode::ACCEPTED,
        Json(ServiceRestart { restarting: true }),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use crate::api::tests::OneShotExt;

    /// Les surcharges d'environnement sont globales : les tests qui les
    /// touchent (helper root) se succèdent sous ce verrou.
    static ENV: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(|| tokio::sync::Mutex::new(()));

    #[tokio::test]
    async fn system_info_reports_hostname() {
        // Sur la machine de test (x86_64) il n'y a pas de device tree :
        // model est absent, mais le nom d'hôte est toujours renseigné.
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);
        let response = app.oneshot_get("/api/system/info").await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let info: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert!(!info["hostname"].as_str().unwrap_or("").is_empty());
    }

    #[tokio::test]
    async fn poweroff_endpoint_reports_availability() {
        let guard = ENV.lock().await;
        // /bin/true répond 0 à n'importe quoi : le « helper » est
        // considéré comme disponible, l'arrêt ne fait rien. Sans sudo :
        // PIONDES_POWER_SUDO vide (les machines de test n'ont pas
        // d'entrée sudoers pour /bin/true).
        std::env::set_var("PIONDES_POWER_HELPER", "/bin/true");
        std::env::set_var("PIONDES_POWER_SUDO", "");
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);

        let response = app.clone().oneshot_get("/api/system/poweroff").await;
        assert_eq!(response.status(), axum::http::StatusCode::OK);

        let response = app
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/poweroff",
                &serde_json::json!({}),
            )
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);

        std::env::remove_var("PIONDES_POWER_HELPER");
        std::env::remove_var("PIONDES_POWER_SUDO");
        drop(guard);
    }

    #[tokio::test]
    async fn reboot_endpoint_triggers_helper_and_restart_is_202() {
        let guard = ENV.lock().await;
        // Même principe que le test d'arrêt : /bin/true comme helper.
        std::env::set_var("PIONDES_POWER_HELPER", "/bin/true");
        std::env::set_var("PIONDES_POWER_SUDO", "");
        // Sans redémarrage effectif sur la machine de test.
        std::env::set_var("PIONDES_SERVICE_RESTART", "");
        let state = crate::api::tests::test_state();
        let app = crate::api::router(state);

        let response = app
            .clone()
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/reboot",
                &serde_json::json!({}),
            )
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);

        // Le redémarrage du service répond 202 sans helper root (il
        // ne passe pas par sudo) — l'override vide évite un vrai
        // `systemctl --user restart` qui tuerait la suite de tests.
        let response = app
            .clone()
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/restart",
                &serde_json::json!({}),
            )
            .await;
        assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("corps de réponse");
        let restart: serde_json::Value = serde_json::from_slice(&body).expect("JSON valide");
        assert_eq!(restart["restarting"], true);

        // Un helper indisponible refuse le redémarrage du Pi.
        std::env::set_var("PIONDES_POWER_HELPER", "/inexistant");
        let response = app
            .clone()
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/reboot",
                &serde_json::json!({}),
            )
            .await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );

        // Un helper ancien (sans gestion de « reboot ») doit être refusé :
        // il éteindrait la machine au lieu de la redémarrer.
        let old_helper = dir_helper("old-power", "#!/bin/sh\nexec systemctl poweroff\n");
        std::env::set_var("PIONDES_POWER_HELPER", &old_helper);
        let response = app
            .oneshot_json(
                axum::http::Method::POST,
                "/api/system/reboot",
                &serde_json::json!({}),
            )
            .await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );

        std::env::remove_var("PIONDES_POWER_HELPER");
        std::env::remove_var("PIONDES_POWER_SUDO");
        std::env::remove_var("PIONDES_SERVICE_RESTART");
        drop(guard);
    }

    /// Écrit un script helper factice exécutable et retourne son chemin.
    fn dir_helper(name: &str, content: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("piondes-helper-test-{name}"));
        std::fs::write(&path, content).expect("écriture du helper factice");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
        }
        path
    }
}
