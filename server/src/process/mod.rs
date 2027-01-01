//! Supervision commune des processus externes (ProcessSupervisor).
//!
//! Un seul composant pour démarrer, suivre et arrêter les processus lancés
//! par piondes (`mpv`, `shairport-sync`, …) :
//!
//! - **démarrage contrôlé** : processus dans son **groupe de processus**
//!   dédié (`setsid`) — l'arrêt du groupe emporte aussi ses enfants
//!   éventuels, pas d'orphelins ;
//! - **arrêt gracieux** : SIGTERM au groupe, délai de grâce, puis SIGKILL
//!   et récolte du statut (pas de zombie) ;
//! - **détection de sortie** : `try_wait` récolté à chaque consultation
//!   (`running()`), un enfant tué de l'extérieur ne reste pas zombie ;
//! - **politique de relance** ([`RestartPolicy`]) : `Never` (le lecteur
//!   radio est relancé par une action utilisateur) ou `OnCrash` avec
//!   backoff exponentiel borné (shairport-sync doit revenir après un
//!   crash sans ressusciter en boucle si le binaire est cassé) ;
//! - **logs exploitables** : sortie d'erreur optionnellement capturée
//!   vers le journal (`tracing`) au lieu de `/dev/null`.
//!
//! Prototype du sprint 2 (`plans/next.md`, PROC-02) : mpv (radio) et
//! shairport-sync (AirPlay) passent par le superviseur ; welle-cli,
//! Soloist et Snapcast gardent leur gestionnaire propre pour
//! l'instant — migration progressive, la prochaine source à migrer
//! réutilisera ce composant tel quel.
//!
//! ## Audit du cycle de vie par processus (0.7.1, PROC-02)
//!
//! | Processus | Lancement | Arrêt | Crash détecté | Relance |
//! |---|---|---|---|---|
//! | mpv (radio) | superviseur (groupe dédié) | superviseur, SIGTERM→SIGKILL | oui (`running()`, faucheur) | explicite (l'utilisateur relance) |
//! | mpv (DAB+) | enfant brut + `wait` | `stop_playback` | oui — welle mort ⇒ lecture nettoyée | explicite |
//! | welle-cli | enfant brut (verrou mutex) | kill + wait, délai de grâce au lancement | oui (`try_wait` dans `status`) | explicite |
//! | shairport-sync | superviseur | superviseur | oui | `OnCrash`, backoff borné |
//! | Soloist | enfant brut + boucle de reconnexion ws | kill + wait | oui (`try_wait` dans `status`) | boucle de reconnexion (10 s) |
//! | snapclient / snapserver | enfants bruts (verrou état) | kill + wait | oui (`try_wait` dans `status`) | explicite (mDNS persiste) |
//!
//! Nettoyage au démarrage (`stale.rs`) : tout enfant d'une exécution
//! précédente (arrêt brutal) est identifié par UID + marqueurs
//! d'arguments, puis arrêté (PRO-01).

use std::sync::Arc;
use std::time::Duration;

use tokio::process::{Child, Command};
use tokio::sync::Mutex;

/// Politique de relance après une sortie involontaire du processus.
#[derive(Debug, Clone, Default)]
pub enum RestartPolicy {
    /// Aucune relance automatique : l'utilisateur (ou l'orchestrateur
    /// des sources) relancera explicitement.
    #[default]
    Never,
    /// Relance sur crash, avec backoff exponentiel borné. Après
    /// `max_restarts` tentatives consécutives, on abandonne (le
    /// message d'erreur reste consultable — un watcher de plus haut
    /// niveau peut retenter plus tard).
    OnCrash {
        initial_backoff: Duration,
        max_backoff: Duration,
        max_restarts: u32,
    },
}

/// Erreur de lancement d'un processus supervisé.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct SpawnError(pub String);

/// Sortie enregistrée du dernier processus.
#[derive(Debug, Clone)]
pub struct Exit {
    /// Sortie voulue par nous (stop ou remplacement) ou subie (crash).
    pub intentional: bool,
    /// Description du statut de sortie (« signal 15 », « code 1 »…).
    pub detail: String,
}

#[derive(Default)]
struct Inner {
    child: Option<Child>,
    pid: Option<u32>,
    /// Première ligne écrite sur stderr par le processus courant
    /// (bornée) : la cause d'un mort-né, exposée au statut.
    first_stderr: Option<String>,
    /// Génération du processus courant : incrémentée à chaque action
    /// intentionnelle (spawn, stop) — le « faucheur » de relance
    /// s'arrête dès que sa génération n'est plus la courante.
    epoch: u64,
    /// Command builder des relances automatiques (copie de celui du
    /// dernier spawn intentionnel).
    builder: Option<Arc<dyn Fn() -> Command + Send + Sync>>,
    restarts: u32,
    exit: Option<Exit>,
}

/// Superviseur d'un unique processus externe.
pub struct ProcessSupervisor {
    label: &'static str,
    policy: RestartPolicy,
    stderr_trace: bool,
    inner: Arc<Mutex<Inner>>,
    /// Sérialise les `spawn` complets (arrêt de l'ancien + lancement +
    /// état) : deux lancements simultanés — par exemple un `apply()` et
    /// la boucle de surveillance d'une source — ne doivent jamais
    /// produire deux processus dont le premier devient orphelin (il
    /// garderait ses ports et le second crasherait en boucle).
    spawn_lock: Arc<Mutex<()>>,
}

impl ProcessSupervisor {
    /// Superviseur sans relance automatique, stderr vers `/dev/null`.
    pub fn new(label: &'static str) -> Self {
        Self {
            label,
            policy: RestartPolicy::Never,
            stderr_trace: false,
            inner: Arc::new(Mutex::new(Inner::default())),
            spawn_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Politique de relance sur crash.
    pub fn with_restart_policy(mut self, policy: RestartPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Capture la sortie d'erreur du processus vers le journal
    /// (`tracing`, niveau DEBUG) — utile pour diagnostiquer un binaire
    /// qui refuse de démarrer ou crashe.
    pub fn with_stderr_trace(mut self) -> Self {
        self.stderr_trace = true;
        self
    }

    /// Démarre le processus (remplace un éventuel processus en cours :
    /// arrêt gracieux d'abord). Le processus vit dans son propre groupe
    /// de processus ; son PID est renvoyé.
    pub async fn spawn<F>(&self, build: F) -> Result<u32, SpawnError>
    where
        F: Fn() -> Command + Send + Sync + 'static,
    {
        // Le verrou couvre l'arrêt de l'éventuel processus en cours,
        // le lancement et la mise à jour de l'état : un spawn concurrent
        // attend, puis remplace proprement le nouveau-né au lieu de
        // courir en parallèle (deux processus, le premier orphelin).
        let _serial = self.spawn_lock.lock().await;
        self.stop().await;
        let mut command = build();
        // Groupe de processus dédié : l'arrêt du groupe n'emporte que
        // ce processus et ses enfants, jamais un voisin du système.
        command.process_group(0);
        if self.stderr_trace {
            command.stderr(std::process::Stdio::piped());
        } else {
            command.stderr(std::process::Stdio::null());
        }
        let label = self.label;
        let mut spawned = command
            .spawn()
            .map_err(|err| SpawnError(format!("{label} : lancement impossible : {err}")))?;
        let pid = spawned
            .id()
            .ok_or_else(|| SpawnError(format!("{label} : pas de PID")))?;
        if self.stderr_trace {
            if let Some(stderr) = spawned.stderr.take() {
                let inner = Arc::clone(&self.inner);
                tokio::spawn(async move {
                    use tokio::io::AsyncReadExt;
                    let mut reader = tokio::io::BufReader::new(stderr);
                    let mut buf = Vec::with_capacity(4096);
                    loop {
                        buf.clear();
                        // read_buf remplit la capacité libre du Vec : un
                        // read(&mut buf) déréférencerait le Vec vidé en
                        // slice de longueur nulle, rendrait Ok(0) (EOF
                        // immédiat), fermerait le pipe et l'enfant
                        // mourrait en EPIPE à sa première écriture.
                        match reader.read_buf(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(_) => {
                                let line = String::from_utf8_lossy(&buf);
                                tracing::debug!(target: "piondes::process", stderr = %line.trim_end(), "{label}");
                                // Première ligne seulement, bornée :
                                // la cause d'un mort-né tiendra dans
                                // le statut de la source.
                                let mut inner = inner.lock().await;
                                if inner.first_stderr.is_none() {
                                    let mut line = line.trim_end().to_string();
                                    if line.len() > 300 {
                                        line.truncate(300);
                                    }
                                    inner.first_stderr = Some(line);
                                }
                            }
                        }
                    }
                });
            }
        }
        tracing::debug!(target: "piondes::process", label, pid, "processus lancé");

        let builder = Arc::new(build);
        {
            let mut inner = self.inner.lock().await;
            inner.child = Some(spawned);
            inner.pid = Some(pid);
            inner.epoch += 1;
            inner.builder = Some(builder);
            inner.restarts = 0;
            inner.exit = None;
            inner.first_stderr = None;
        }
        if let RestartPolicy::OnCrash { .. } = &self.policy {
            let inner = Arc::clone(&self.inner);
            let policy = self.policy.clone();
            let epoch = self.inner.lock().await.epoch;
            let supervisor = SupervisorHandle {
                inner,
                policy,
                stderr_trace: self.stderr_trace,
            };
            tokio::spawn(async move {
                supervisor.reap(epoch, label).await;
            });
        }
        Ok(pid)
    }

    /// Arrêt gracieux : SIGTERM au groupe, délai de grâce, SIGKILL aux
    /// survivants, statut récolté. Toute relance automatique est
    /// annulée.
    pub async fn stop(&self) {
        let (child, epoch) = {
            let mut inner = self.inner.lock().await;
            inner.epoch += 1;
            inner.exit = Some(Exit {
                intentional: true,
                detail: String::from("arrêt demandé"),
            });
            (inner.child.take(), inner.epoch)
        };
        let Some(mut child) = child else {
            return;
        };
        let pid = child.id().unwrap_or_default() as i32;
        if pid > 0 {
            // Groupe dédié : un seul signal pour le processus et ses
            // éventuels enfants.
            unsafe {
                libc::kill(-pid, libc::SIGTERM);
            }
        } else {
            let _ = child.start_kill();
        }
        let grace = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
        let mut child = match grace {
            Ok(Ok(status)) => {
                tracing::debug!(target: "piondes::process", label = self.label, pid, ?status, "processus arrêté");
                return;
            }
            Ok(Err(err)) => {
                tracing::warn!(target: "piondes::process", label = self.label, pid, error = %err, "attente de fin impossible");
                let _ = epoch;
                return;
            }
            Err(_) => child,
        };
        tracing::warn!(target: "piondes::process", label = self.label, pid, "processus récalcitrant : SIGKILL");
        if pid > 0 {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
        let _ = child.start_kill();
        let _ = child.wait().await;
    }

    /// Le processus vit-il encore ? Récolte le statut de sortie au
    /// passage — un enfant tué de l'extérieur ne reste pas zombie.
    pub async fn running(&self) -> bool {
        let mut inner = self.inner.lock().await;
        match inner.child.as_mut() {
            None => false,
            Some(child) => match child.try_wait() {
                Ok(None) => true,
                Ok(Some(status)) => {
                    tracing::debug!(target: "piondes::process", label = self.label, ?status, "processus sorti");
                    inner.child = None;
                    inner.pid = None;
                    inner.exit = Some(Exit {
                        intentional: false,
                        detail: format!("sorti : {status}"),
                    });
                    false
                }
                Err(err) => {
                    tracing::warn!(target: "piondes::process", label = self.label, error = %err, "consultation du processus impossible");
                    inner.child = None;
                    inner.pid = None;
                    inner.exit = Some(Exit {
                        intentional: false,
                        detail: format!("inconsultable : {err}"),
                    });
                    false
                }
            },
        }
    }

    /// Dernière sortie enregistrée (arrêt demandé ou crash).
    pub async fn last_exit(&self) -> Option<Exit> {
        self.inner.lock().await.exit.clone()
    }

    /// Première ligne écrite sur stderr par le processus courant
    /// (bornée) — typiquement la raison d'un mort-né.
    pub async fn first_stderr_line(&self) -> Option<String> {
        self.inner.lock().await.first_stderr.clone()
    }
}

/// Tâche de fond qui relance le processus après un crash (politique
/// `OnCrash`) tant que sa génération est courante.
struct SupervisorHandle {
    inner: Arc<Mutex<Inner>>,
    policy: RestartPolicy,
    stderr_trace: bool,
}

impl SupervisorHandle {
    async fn reap(self, my_epoch: u64, label: &'static str) {
        let RestartPolicy::OnCrash {
            initial_backoff,
            max_backoff,
            max_restarts,
        } = &self.policy
        else {
            return;
        };
        let mut backoff = *initial_backoff;
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let mut inner = self.inner.lock().await;
            if inner.epoch != my_epoch {
                // Remplacé ou arrêté intentionnellement : le nouveau
                // processus (s'il y en a un) a son propre faucheur.
                return;
            }
            match inner.child.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(None) => continue,
                    Ok(Some(status)) => {
                        tracing::warn!(target: "piondes::process", label, ?status, "processus sorti (crash)");
                        inner.child = None;
                        inner.pid = None;
                        inner.exit = Some(Exit {
                            intentional: false,
                            detail: format!("crash : {status}"),
                        });
                    }
                    Err(_) => {
                        inner.child = None;
                    }
                },
                None => {
                    // Déjà récolté (running() l'a vu avant nous) : la
                    // génération nous dit si on est toujours responsable.
                    if let Some(Exit {
                        intentional: true, ..
                    }) = inner.exit.as_ref()
                    {
                        return;
                    }
                }
            }
            if inner.restarts >= *max_restarts {
                tracing::error!(target: "piondes::process", label, restarts = inner.restarts, "processus : relances épuisées, abandon");
                return;
            }
            let Some(builder) = inner.builder.clone() else {
                return;
            };
            inner.restarts += 1;
            let restarts = inner.restarts;
            drop(inner);
            tracing::info!(target: "piondes::process", label, restarts, "relance du processus après crash");
            tokio::time::sleep(backoff).await;
            backoff = backoff.saturating_mul(2).min(*max_backoff);
            let mut command = builder();
            command.process_group(0);
            if self.stderr_trace {
                command.stderr(std::process::Stdio::piped());
            } else {
                command.stderr(std::process::Stdio::null());
            }
            match command.spawn() {
                Ok(mut child) => {
                    if self.stderr_trace {
                        if let Some(stderr) = child.stderr.take() {
                            tokio::spawn(async move {
                                use tokio::io::AsyncReadExt;
                                let mut reader = tokio::io::BufReader::new(stderr);
                                let mut buf = Vec::with_capacity(4096);
                                loop {
                                    buf.clear();
                                    match reader.read(&mut buf).await {
                                        Ok(0) | Err(_) => return,
                                        Ok(_) => {
                                            let line = String::from_utf8_lossy(&buf);
                                            tracing::debug!(target: "piondes::process", stderr = %line.trim_end(), "{label}");
                                        }
                                    }
                                }
                            });
                        }
                    }
                    let pid = child.id().unwrap_or_default();
                    let mut inner = self.inner.lock().await;
                    if inner.epoch != my_epoch {
                        // Arrêté pendant la relance : on ne pose pas le
                        // processus dans le slot (il sera tué juste après).
                        drop(inner);
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                        return;
                    }
                    inner.child = Some(child);
                    inner.pid = Some(pid);
                    inner.exit = None;
                }
                Err(err) => {
                    tracing::warn!(target: "piondes::process", label, error = %err, "relance impossible");
                    let mut inner = self.inner.lock().await;
                    if inner.epoch == my_epoch {
                        inner.exit = Some(Exit {
                            intentional: false,
                            detail: format!("relance impossible : {err}"),
                        });
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sleep_command(seconds: u64) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &format!("exec sleep {seconds}")]);
        command
    }

    fn exit_command() -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exit 3"]);
        command
    }

    #[tokio::test]
    async fn spawn_runs_and_stop_reaps() {
        let supervisor = ProcessSupervisor::new("test-sleep");
        let pid = supervisor
            .spawn(move || sleep_command(300))
            .await
            .expect("lancement");
        assert!(supervisor.running().await, "le processus doit être vivant");
        supervisor.stop().await;
        assert!(!supervisor.running().await, "le processus doit être arrêté");
        let exit = supervisor.last_exit().await.expect("sortie enregistrée");
        assert!(exit.intentional);
        // Le groupe de processus n'existe plus : pas d'orphelin.
        let alive = unsafe { libc::kill(-(pid as i32), 0) == 0 };
        assert!(!alive, "le groupe de processus doit être mort");
    }

    #[tokio::test]
    async fn external_kill_is_detected() {
        let supervisor = ProcessSupervisor::new("test-killed");
        let pid = supervisor
            .spawn(move || sleep_command(300))
            .await
            .expect("lancement");
        unsafe {
            libc::kill(pid as i32, libc::SIGKILL);
        }
        // try_wait récolte le statut : pas de zombie, sortie enregistrée.
        for _ in 0..20 {
            if !supervisor.running().await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!supervisor.running().await, "le kill externe doit être vu");
        let exit = supervisor.last_exit().await.expect("sortie enregistrée");
        assert!(!exit.intentional, "sortie externe = subie");
    }

    #[tokio::test]
    async fn crash_restart_policy_respawns_then_gives_up() {
        let supervisor =
            ProcessSupervisor::new("test-crash").with_restart_policy(RestartPolicy::OnCrash {
                initial_backoff: Duration::from_millis(50),
                max_backoff: Duration::from_millis(100),
                max_restarts: 2,
            });
        supervisor.spawn(exit_command).await.expect("lancement");
        // Le processus sort immédiatement (exit 3) : deux relances puis
        // abandon. Le faucheur scrute toutes les 250 ms + backoff.
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert!(
            !supervisor.running().await,
            "après épuisement des relances, plus rien ne tourne"
        );
        let exit = supervisor.last_exit().await.expect("sortie enregistrée");
        assert!(!exit.intentional, "abandon après crash");
    }

    #[tokio::test]
    async fn stop_cancels_automatic_restart() {
        let supervisor = ProcessSupervisor::new("test-stop-cancel").with_restart_policy(
            RestartPolicy::OnCrash {
                initial_backoff: Duration::from_millis(200),
                max_backoff: Duration::from_millis(400),
                max_restarts: 10,
            },
        );
        supervisor.spawn(exit_command).await.expect("lancement");
        // Laisse le crash être vu, puis stop avant la relance.
        tokio::time::sleep(Duration::from_millis(100)).await;
        supervisor.stop().await;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(
            !supervisor.running().await,
            "un stop doit annuler toute relance automatique"
        );
    }

    #[tokio::test]
    async fn spawn_replaces_previous_process() {
        let supervisor = ProcessSupervisor::new("test-replace");
        let first = supervisor
            .spawn(move || sleep_command(300))
            .await
            .expect("lancement");
        let second = supervisor
            .spawn(move || sleep_command(300))
            .await
            .expect("relancement");
        assert_ne!(first, second, "un nouveau processus remplace l'ancien");
        assert!(supervisor.running().await);
        supervisor.stop().await;
    }

    #[tokio::test]
    async fn concurrent_spawns_leave_a_single_process() {
        // Régression d'une course observée en production : un apply() et
        // la boucle de surveillance lançaient le daemon en même temps —
        // deux enfants, le premier orphelin (ports occupés) et le second
        // en crash-loop jusqu'à épuisement de la politique de relance.
        // Les spawn sérialisés ne doivent jamais laisser d'orphelin :
        // le second remplace proprement le premier.
        let supervisor = Arc::new(ProcessSupervisor::new("test-race"));
        let (first, second) = {
            let a = Arc::clone(&supervisor);
            let b = Arc::clone(&supervisor);
            let (a, b) = tokio::join!(
                a.spawn(move || sleep_command(300)),
                b.spawn(move || sleep_command(300))
            );
            (a.expect("premier lancement"), b.expect("second lancement"))
        };
        assert!(supervisor.running().await, "un processus doit être vivant");
        // Un seul des deux groupes survit : l'autre a été arrêté
        // proprement par le spawn suivant.
        let group_alive = |pid: u32| unsafe { libc::kill(-(pid as i32), 0) == 0 };
        let alive = [group_alive(first), group_alive(second)];
        assert_eq!(
            alive.iter().filter(|a| **a).count(),
            1,
            "exactement un des deux processus doit survivre (vivants : {alive:?}, pids {first}/{second})"
        );
        supervisor.stop().await;
        assert!(!supervisor.running().await);
        assert!(
            !group_alive(first),
            "le survivant doit être arrêté par stop"
        );
        assert!(
            !group_alive(second),
            "le survivant doit être arrêté par stop"
        );
    }
}
