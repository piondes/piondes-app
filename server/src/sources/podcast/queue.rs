//! File de lecture des podcasts (POD-04) — l'ordre appartient à
//! l'utilisateur, la persistance au gestionnaire.
//!
//! La file est une simple liste ordonnée d'identifiants d'épisodes :
//! l'ordre du vecteur EST l'ordre de lecture. L'épisode « en cours »
//! est un pointeur séparé (il peut ne pas être dans la file — lecture
//! immédiate hors file).
//!
//! Modes :
//! - **manuel** : l'utilisateur ajoute, déplace, supprime ;
//! - **automatique** : à l'actualisation d'un flux `auto_queue`, les
//!   nouveaux épisodes entrent en file (sans doublon ; l'ordre
//!   plus-récent-d'abord est réglable).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Une entrée de la file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueEntry {
    pub episode_id: String,
    pub added_at: DateTime<Utc>,
}

/// File persistée (podcast_queue.json).
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct QueueBook {
    /// L'ordre du vecteur est l'ordre de lecture.
    pub entries: Vec<QueueEntry>,
}

/// Vue d'une entrée de file pour l'API : position + épisode + marque
/// « en cours ».
#[derive(Debug, Serialize)]
pub struct QueueView {
    /// Position dans la file (commence à 0).
    pub position: usize,
    /// Épisode en cours de lecture.
    pub current: bool,
    #[serde(flatten)]
    pub episode: crate::sources::podcast::models::EpisodeView,
}

/// Ordre d'entrée en file automatique des nouveaux épisodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoQueueOrder {
    /// Le plus récent entre en tête de file (défaut : on écoute les
    /// nouveautés d'abord).
    #[default]
    NewestFirst,
    /// Le plus ancien d'abord (séquence chronologique).
    OldestFirst,
}

/// Opérations de file sur le gestionnaire (POD-04).
impl super::PodcastManager {
    /// La file, ordre compris, chaque entrée avec son épisode et la
    /// marque « en cours ».
    pub async fn queue_list(&self) -> Vec<QueueView> {
        let queue = self.queue.read().await;
        let current = self.current.lock().await.clone();
        let mut views = Vec::with_capacity(queue.entries.len());
        for (position, entry) in queue.entries.iter().enumerate() {
            if let Some(episode) = self.episode_view(&entry.episode_id).await {
                views.push(QueueView {
                    position,
                    current: current.as_deref() == Some(entry.episode_id.as_str()),
                    episode,
                });
            }
        }
        views
    }

    /// Nombre d'entrées (diagnostic, tests).
    pub async fn queue_len(&self) -> usize {
        self.queue.read().await.entries.len()
    }

    /// L'épisode en cours de lecture (None = rien ne joue).
    pub async fn queue_current(&self) -> Option<String> {
        self.current.lock().await.clone()
    }

    /// Ajoute un épisode en fin de file. Déjà présent : aucun doublon
    /// (POD-04, « ne pas ajouter les épisodes déjà présents »).
    pub async fn enqueue(&self, episode_id: &str) -> bool {
        let mut queue = self.queue.write().await;
        if queue
            .entries
            .iter()
            .any(|entry| entry.episode_id == episode_id)
        {
            return false;
        }
        queue.entries.push(QueueEntry {
            episode_id: episode_id.to_string(),
            added_at: crate::sources::podcast::models::now_utc(),
        });
        let _ = super::storage::save_queue(&self.files, &queue);
        drop(queue);
        let _ = self.events.send(crate::api::ws::Event::PodcastQueueChanged);
        true
    }

    /// Insère un épisode juste après l'épisode en cours (« lire
    /// ensuite », POD-04) — ou en fin de file si rien ne joue.
    pub async fn enqueue_next(&self, episode_id: &str) -> bool {
        let current = self.current.lock().await.clone();
        let mut queue = self.queue.write().await;
        if queue
            .entries
            .iter()
            .any(|entry| entry.episode_id == episode_id)
        {
            return false;
        }
        let insert_at = current
            .and_then(|current| {
                queue
                    .entries
                    .iter()
                    .position(|entry| entry.episode_id == current)
            })
            .map(|position| position + 1)
            .unwrap_or(queue.entries.len());
        queue.entries.insert(
            insert_at,
            QueueEntry {
                episode_id: episode_id.to_string(),
                added_at: crate::sources::podcast::models::now_utc(),
            },
        );
        let _ = super::storage::save_queue(&self.files, &queue);
        drop(queue);
        let _ = self.events.send(crate::api::ws::Event::PodcastQueueChanged);
        true
    }

    /// Ajoute tous les épisodes d'un podcast (du plus récent au plus
    /// ancien), sans doublon. `only_unread` : sauter les épisodes déjà
    /// lus ou terminés.
    pub async fn enqueue_podcast(&self, podcast_id: &str, only_unread: bool) -> usize {
        let mut episodes = self.episodes(podcast_id).await.unwrap_or_default();
        if only_unread {
            episodes.retain(|episode| {
                episode.playback_state == crate::sources::podcast::models::PlaybackState::Unread
            });
        }
        let mut queue = self.queue.write().await;
        let mut added = 0;
        for episode in &episodes {
            if queue
                .entries
                .iter()
                .any(|entry| entry.episode_id == episode.episode.id)
            {
                continue;
            }
            queue.entries.push(QueueEntry {
                episode_id: episode.episode.id.clone(),
                added_at: crate::sources::podcast::models::now_utc(),
            });
            added += 1;
        }
        let _ = super::storage::save_queue(&self.files, &queue);
        drop(queue);
        if added > 0 {
            let _ = self.events.send(crate::api::ws::Event::PodcastQueueChanged);
        }
        added
    }

    /// Nouveaux épisodes d'un flux `auto_queue` : entrent en file
    /// automatiquement (mode automatique, POD-04). L'ordre vient de la
    /// configuration globale.
    pub(crate) async fn auto_enqueue(
        &self,
        queue: &mut crate::sources::podcast::queue::QueueBook,
        new_ids: &[String],
        order: AutoQueueOrder,
    ) {
        let mut ids = new_ids.to_vec();
        if order == AutoQueueOrder::NewestFirst {
            // Les plus récents entrent en tête de file.
            ids.reverse();
            for episode_id in ids {
                if queue
                    .entries
                    .iter()
                    .any(|entry| entry.episode_id == episode_id)
                {
                    continue;
                }
                queue.entries.insert(
                    0,
                    QueueEntry {
                        episode_id,
                        added_at: crate::sources::podcast::models::now_utc(),
                    },
                );
            }
        } else {
            for episode_id in ids {
                if queue
                    .entries
                    .iter()
                    .any(|entry| entry.episode_id == episode_id)
                {
                    continue;
                }
                queue.entries.push(QueueEntry {
                    episode_id,
                    added_at: crate::sources::podcast::models::now_utc(),
                });
            }
        }
    }

    /// Retire un épisode de la file.
    pub async fn queue_remove(&self, episode_id: &str) {
        let mut queue = self.queue.write().await;
        let before = queue.entries.len();
        queue.entries.retain(|entry| entry.episode_id != episode_id);
        if queue.entries.len() != before {
            let _ = super::storage::save_queue(&self.files, &queue);
            drop(queue);
            let _ = self.events.send(crate::api::ws::Event::PodcastQueueChanged);
        }
    }

    /// Réorganise (glisser-déposer du front) : déplace l'entrée
    /// `from` vers la position `to`.
    pub async fn queue_move(&self, from: usize, to: usize) -> bool {
        let mut queue = self.queue.write().await;
        if from >= queue.entries.len() || to >= queue.entries.len() || from == to {
            return false;
        }
        let entry = queue.entries.remove(from);
        queue.entries.insert(to, entry);
        let _ = super::storage::save_queue(&self.files, &queue);
        drop(queue);
        let _ = self.events.send(crate::api::ws::Event::PodcastQueueChanged);
        true
    }

    /// Vide la file (l'épisode en cours, lui, continue de jouer).
    pub async fn queue_clear(&self) {
        let mut queue = self.queue.write().await;
        queue.entries.clear();
        let _ = super::storage::save_queue(&self.files, &queue);
        drop(queue);
        let _ = self.events.send(crate::api::ws::Event::PodcastQueueChanged);
    }

    /// Retire de la file les épisodes d'un abonnement supprimé.
    pub(crate) async fn queue_retain_podcast(&self, podcast_id: &str, episode_ids: &[String]) {
        let mut queue = self.queue.write().await;
        let before = queue.entries.len();
        queue
            .entries
            .retain(|entry| !episode_ids.contains(&entry.episode_id));
        let _ = podcast_id; // l'identifiant du podcast n'entre pas en file
        if queue.entries.len() != before {
            let _ = super::storage::save_queue(&self.files, &queue);
        }
    }

    /// Prochain épisode de la file après `current` (ordre de lecture),
    /// retiré de la file (l'épisode terminé la quitte, comme Podcast
    /// Addict).
    pub(crate) async fn take_next(&self, current: Option<&str>) -> Option<String> {
        let queue = self.queue.read().await;
        let start = match current {
            Some(current) => queue
                .entries
                .iter()
                .position(|entry| entry.episode_id == current)
                .map(|position| position + 1)
                .unwrap_or(0),
            None => 0,
        };
        // Sans retrait : l'épisode en lecture reste dans la file
        // jusqu'à sa fin — c'est alors qu'il la quitte (POD-04).
        queue
            .entries
            .get(start)
            .map(|entry| entry.episode_id.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_book_order_is_vector_order() {
        let mut book = QueueBook::default();
        book.entries.push(QueueEntry {
            episode_id: "a".into(),
            added_at: crate::sources::podcast::models::now_utc(),
        });
        book.entries.push(QueueEntry {
            episode_id: "b".into(),
            added_at: crate::sources::podcast::models::now_utc(),
        });
        let json = serde_json::to_string(&book).expect("sérialisation");
        assert!(json.contains(r#""episode_id":"a""#));
        let back: QueueBook = serde_json::from_str(&json).expect("relecture");
        assert_eq!(back.entries[1].episode_id, "b");
    }
}
