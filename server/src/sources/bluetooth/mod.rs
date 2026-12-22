//! Source Bluetooth : le Pi comme enceinte (A2DP sink).
//!
//! Le contrôle passe par BlueZ sur le bus système (D-Bus, via zbus) :
//! nom de l'appareil, visibilité, appairage (agent NoInputNoOutput :
//! accepté sans confirmation, comme une enceinte classique), liste des
//! appareils connus/connectés. L'audio A2DP est capté par
//! PipeWire/WirePlumber, qui négocie les codecs de haute qualité (AAC,
//! aptX, LDAC selon le matériel) sans code spécifique côté backend.
//!
//! Exclusivité des sources : le watcher détecte le passage d'un transport
//! A2DP à « active » (un téléphone lance la musique) et déclenche un hook
//! chargé de mettre en pause les autres sources ; inversement, les autres
//! sources demandent au manager de couper le streaming
//! (`stop_playback` : déconnexion des appareils connectés).

use std::{path::PathBuf, sync::Arc, time::Duration};

use futures_util::StreamExt;
use serde::Serialize;
use tokio::sync::{broadcast, Mutex, RwLock};
use zbus::zvariant::OwnedValue;

use crate::{
    api::ws::Event,
    config::Config,
    sources::{SourceKind, SourceStatus},
};

const BLUEZ: &str = "org.bluez";
/// Chemin des services BlueZ (AgentManager1...).
const ROOT_PATH: &str = "/org/bluez";
/// ObjectManager de BlueZ : à la racine du bus, selon les versions.
const MANAGED_ROOT: &str = "/";
const AGENT_PATH: &str = "/org/bluez/agent/piondes";

#[derive(Debug, thiserror::Error)]
pub enum BluetoothError {
    #[error("aucun adaptateur Bluetooth détecté (BlueZ installé et service actif ?)")]
    AdapterAbsent,
    #[error("erreur D-Bus (BlueZ) : {0}")]
    Zbus(#[from] zbus::Error),
    #[error("appareil inconnu : {0}")]
    UnknownDevice(String),
    #[error("paramètre invalide : {0}")]
    Invalid(String),
    #[error("impossible de sauvegarder la configuration : {0}")]
    Persist(String),
}

/// Appareil Bluetooth connu de BlueZ (appairé ou connecté).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BtDevice {
    pub address: String,
    pub name: String,
    pub connected: bool,
    pub paired: bool,
    pub trusted: bool,
    /// Chemin d'objet BlueZ (interne, non exposé par l'API).
    #[serde(skip)]
    pub dbus_path: String,
}

/// Streaming A2DP en cours.
#[derive(Debug, Clone, Serialize)]
pub struct BtStream {
    pub address: String,
    pub name: String,
    /// Codec négocié (SBC, AAC, codec vendor aptX/LDAC... si identifiable).
    pub codec: Option<String>,
}

/// État complet de la source, exposé par l'API.
#[derive(Debug, Clone, Serialize)]
pub struct BluetoothStatus {
    pub adapter_present: bool,
    /// Adaptateur allumé (Powered) : sans lui, BlueZ refuse Discoverable.
    pub powered: bool,
    pub address: Option<String>,
    pub alias: String,
    pub discoverable: bool,
    pub pairable: bool,
    pub devices: Vec<BtDevice>,
    pub streaming: Option<BtStream>,
}

/// État observé du système, maintenu par le watcher D-Bus.
#[derive(Debug, Default)]
struct BtState {
    adapter_present: bool,
    /// Réglages (alias/visibilité/allumage) appliqués à l'adaptateur
    /// courant ; remis à faux quand l'adaptateur disparaît ou que
    /// l'allumage échoue, pour retenter au prochain événement.
    settings_applied: bool,
    adapter_path: Option<String>,
    address: Option<String>,
    alias: String,
    powered: bool,
    discoverable: bool,
    pairable: bool,
    devices: Vec<BtDevice>,
    streaming: Option<BtStream>,
}

pub struct BluetoothManager {
    config: Arc<RwLock<Config>>,
    config_path: PathBuf,
    events: broadcast::Sender<Event>,
    state: RwLock<BtState>,
    connection: Mutex<Option<zbus::Connection>>,
    /// Déclenché quand un transport A2DP passe en « active » (un téléphone
    /// lance la musique) : exclusivité des sources. Câblé par main.rs.
    streaming_started_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl BluetoothManager {
    pub fn new(
        config: Arc<RwLock<Config>>,
        config_path: PathBuf,
        events: broadcast::Sender<Event>,
    ) -> Arc<Self> {
        let manager = Arc::new(Self {
            config,
            config_path,
            events,
            state: RwLock::new(BtState::default()),
            connection: Mutex::new(None),
            streaming_started_hook: Mutex::new(None),
        });
        tokio::spawn({
            let manager = Arc::clone(&manager);
            async move {
                // Boucle de vie : connexion au bus système (BlueZ peut
                // démarrer après nous), application de la configuration,
                // puis boucle de signaux.
                loop {
                    match manager.connect_and_watch().await {
                        Ok(()) => return,
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                "BlueZ indisponible : nouvelle tentative dans 10 s"
                            );
                            {
                                let mut state = manager.state.write().await;
                                state.adapter_present = false;
                            }
                            let _ = manager.events.send(Event::SourceChanged);
                            tokio::time::sleep(Duration::from_secs(10)).await;
                        }
                    }
                }
            }
        });
        manager
    }

    /// Enregistre le callback déclenché au démarrage d'un streaming A2DP.
    pub async fn set_streaming_started_hook(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        *self.streaming_started_hook.lock().await = Some(hook);
    }

    /// État complet (cache du watcher).
    pub async fn status(&self) -> BluetoothStatus {
        let state = self.state.read().await;
        BluetoothStatus {
            adapter_present: state.adapter_present,
            powered: state.powered,
            address: state.address.clone(),
            alias: state.alias.clone(),
            discoverable: state.discoverable,
            pairable: state.pairable,
            devices: state.devices.clone(),
            streaming: state.streaming.clone(),
        }
    }

    /// Statut condensé pour la liste générale des sources.
    pub async fn source_status(&self) -> SourceStatus {
        let state = self.state.read().await;
        if !state.adapter_present {
            return SourceStatus::coded(
                SourceKind::Bluetooth,
                false,
                String::from("adaptateur Bluetooth absent"),
                "bt_adapter_missing",
                &[],
            );
        }
        if let Some(stream) = &state.streaming {
            let codec = stream
                .codec
                .clone()
                .unwrap_or_else(|| String::from("codec inconnu"));
            return SourceStatus::coded(
                SourceKind::Bluetooth,
                true,
                format!("en streaming : {} ({codec})", stream.name),
                "bt_streaming",
                &[("name", stream.name.clone()), ("codec", codec)],
            );
        }
        if state.discoverable {
            return SourceStatus::coded(
                SourceKind::Bluetooth,
                true,
                format!("visible en tant que « {} »", state.alias),
                "bt_visible",
                &[("alias", state.alias.clone())],
            );
        }
        SourceStatus::coded(
            SourceKind::Bluetooth,
            true,
            format!("« {} » (non visible)", state.alias),
            "bt_hidden",
            &[("alias", state.alias.clone())],
        )
    }

    /// Applique les réglages (nom, visibilité, appairage) : D-Bus d'abord,
    /// puis persistance dans la configuration (source de vérité au
    /// redémarrage suivant).
    pub async fn set_settings(
        &self,
        name: Option<String>,
        discoverable: Option<bool>,
        pairable: Option<bool>,
    ) -> Result<BluetoothStatus, BluetoothError> {
        if let Some(name) = &name {
            if name.trim().is_empty() || name.len() > 248 {
                return Err(BluetoothError::Invalid(String::from(
                    "le nom de l'appareil ne peut pas être vide",
                )));
            }
        }
        let connection = self
            .connection
            .lock()
            .await
            .clone()
            .ok_or(BluetoothError::AdapterAbsent)?;
        let adapter_path = self
            .state
            .read()
            .await
            .adapter_path
            .clone()
            .ok_or(BluetoothError::AdapterAbsent)?;

        let adapter = zbus::Proxy::new(
            &connection,
            BLUEZ,
            adapter_path.as_str(),
            "org.bluez.Adapter1",
        )
        .await?;
        // Allume l'adaptateur si besoin : sans Powered, BlueZ refuse
        // Discoverable/Pairable avec « org.bluez.Error.Failed: Not Powered ».
        if let Err(err) = self.ensure_powered(&adapter).await {
            tracing::warn!(error = %err, "impossible d'allumer l'adaptateur Bluetooth");
        }
        if let Some(name) = &name {
            adapter
                .set_property("Alias", name.clone())
                .await
                .map_err(zbus::Error::from)?;
        }
        if let Some(discoverable) = discoverable {
            if discoverable {
                // Visibilité permanente : sans timeout 0, BlueZ coupe la
                // découverte au bout de 3 minutes (défaut 180 s).
                adapter
                    .set_property("DiscoverableTimeout", 0u32)
                    .await
                    .map_err(zbus::Error::from)?;
            }
            adapter
                .set_property("Discoverable", discoverable)
                .await
                .map_err(zbus::Error::from)?;
        }
        if let Some(pairable) = pairable {
            adapter
                .set_property("Pairable", pairable)
                .await
                .map_err(zbus::Error::from)?;
        }

        // Persistance.
        {
            let mut config = self.config.write().await;
            if let Some(name) = name {
                config.bluetooth_name = name;
            }
            if let Some(discoverable) = discoverable {
                config.bluetooth_discoverable = discoverable;
            }
            if let Some(pairable) = pairable {
                config.bluetooth_pairable = pairable;
            }
            if let Err(err) = config.save(&self.config_path) {
                return Err(BluetoothError::Persist(err.to_string()));
            }
        }

        self.refresh(&connection).await?;
        // Les réglages viennent d'être appliqués : le tick périodique
        // n'a plus à les retenter.
        self.state.write().await.settings_applied = true;
        let _ = self.events.send(Event::SourceChanged);
        Ok(self.status().await)
    }

    /// Déconnecte un appareil (il devra se reconnecter pour rejouer).
    pub async fn disconnect(&self, address: &str) -> Result<BluetoothStatus, BluetoothError> {
        self.call_device_method(address, "Disconnect").await?;
        self.refresh_now().await;
        self.emit_source_changed();
        Ok(self.status().await)
    }

    /// Rafraîchit l'état observé si le bus système est disponible.
    async fn refresh_now(&self) {
        let connection = self.connection.lock().await.clone();
        if let Some(connection) = connection {
            if let Err(err) = self.refresh(&connection).await {
                tracing::warn!(error = %err, "état BlueZ non rafraîchi");
            }
        }
    }

    /// Fait confiance à un appareil (reconnexion automatique autorisée).
    pub async fn set_trusted(
        &self,
        address: &str,
        trusted: bool,
    ) -> Result<BluetoothStatus, BluetoothError> {
        let (connection, device_path) = self.device_path(address).await?;
        let device = zbus::Proxy::new(
            &connection,
            BLUEZ,
            device_path.as_str(),
            "org.bluez.Device1",
        )
        .await?;
        device
            .set_property("Trusted", trusted)
            .await
            .map_err(zbus::Error::from)?;
        self.refresh_now().await;
        self.emit_source_changed();
        Ok(self.status().await)
    }

    /// Oublie définitivement un appareil (appairage inclus).
    pub async fn remove_device(&self, address: &str) -> Result<BluetoothStatus, BluetoothError> {
        let (connection, device_path) = self.device_path(address).await?;
        let adapter_path = self
            .state
            .read()
            .await
            .adapter_path
            .clone()
            .ok_or(BluetoothError::AdapterAbsent)?;
        let adapter = zbus::Proxy::new(
            &connection,
            BLUEZ,
            adapter_path.as_str(),
            "org.bluez.Adapter1",
        )
        .await?;
        let object_path = zbus::zvariant::ObjectPath::try_from(device_path.as_str())
            .map_err(|err| BluetoothError::Invalid(err.to_string()))?;
        adapter.call_method("RemoveDevice", &(object_path)).await?;
        self.emit_source_changed();
        Ok(self.status().await)
    }

    /// Coupe la partie audio Bluetooth (exclusivité des sources) : le ou
    /// les appareils connectés sont déconnectés — le téléphone met sa
    /// lecture en pause, comme si on débranchait un casque. Il se
    /// reconnecte d'un simple tap quand on veut revenir au Bluetooth.
    pub async fn stop_playback(&self) {
        let addresses: Vec<String> = {
            let state = self.state.read().await;
            state
                .devices
                .iter()
                .filter(|d| d.connected)
                .map(|d| d.address.clone())
                .collect()
        };
        if addresses.is_empty() {
            return;
        }
        for address in addresses {
            if let Err(err) = self.call_device_method(&address, "Disconnect").await {
                tracing::warn!(address = %address, error = %err, "déconnexion impossible");
            }
        }
        self.emit_source_changed();
    }

    fn emit_source_changed(&self) {
        let _ = self.events.send(Event::SourceChanged);
    }

    /// Chemin D-Bus d'un appareil par adresse MAC.
    async fn device_path(
        &self,
        address: &str,
    ) -> Result<(zbus::Connection, String), BluetoothError> {
        let state = self.state.read().await;
        let Some(device) = state.devices.iter().find(|d| d.address == address) else {
            return Err(BluetoothError::UnknownDevice(address.to_string()));
        };
        let connection = self
            .connection
            .lock()
            .await
            .clone()
            .ok_or(BluetoothError::AdapterAbsent)?;
        Ok((connection, device.dbus_path.clone()))
    }

    async fn call_device_method(&self, address: &str, method: &str) -> Result<(), BluetoothError> {
        let (connection, device_path) = self.device_path(address).await?;
        let device = zbus::Proxy::new(
            &connection,
            BLUEZ,
            device_path.as_str(),
            "org.bluez.Device1",
        )
        .await?;
        device.call_method(method, &()).await?;
        Ok(())
    }

    /// Enregistre l'agent d'appairage auprès de bluetoothd. À refaire après
    /// chaque redémarrage du démon : l'enregistrement vit dans bluetoothd.
    async fn register_agent(&self, connection: &zbus::Connection) -> Result<(), zbus::Error> {
        let agent_path = zbus::zvariant::ObjectPath::try_from(AGENT_PATH)
            .map_err(|err| zbus::Error::Handshake(err.to_string()))?;
        let agent_manager =
            zbus::Proxy::new(connection, BLUEZ, ROOT_PATH, "org.bluez.AgentManager1").await?;
        agent_manager
            .call_method("RegisterAgent", &(agent_path.clone(), "NoInputNoOutput"))
            .await?;
        if let Err(err) = agent_manager
            .call_method("RequestDefaultAgent", &(agent_path,))
            .await
        {
            tracing::warn!(error = %err, "agent BlueZ non déclaré par défaut");
        }
        Ok(())
    }

    /// Connexion au bus système, application de la configuration et boucle
    /// de signaux. Retourne Ok quand le watcher se termine proprement,
    /// Err pour retenter.
    async fn connect_and_watch(&self) -> Result<(), zbus::Error> {
        let connection = zbus::Connection::system().await?;

        // Agent d'appairage NoInputNoOutput : tout est accepté sans
        // confirmation, comme une enceinte sans écran. Un échec ici
        // (bluetoothd pas encore démarré) est fatal pour ce watcher : il
        // sera retenté par la boucle de supervision.
        let object_server = connection.object_server();
        let agent_path = zbus::zvariant::ObjectPath::try_from(AGENT_PATH)
            .map_err(|err| zbus::Error::Handshake(err.to_string()))?;
        let _ = object_server.at(agent_path, PairingAgent).await;
        self.register_agent(&connection).await?;

        // Les réglages persistés s'appliquent dès que l'adaptateur est
        // prêt (au boot du Pi, le firmware Bluetooth peut charger après
        // piondes : maybe_apply_settings retente tant que ce n'est pas
        // fait, via les signaux et le tick périodique ci-dessous).
        self.maybe_apply_settings(&connection).await;

        if let Err(err) = self.refresh(&connection).await {
            tracing::warn!(error = %err, "état BlueZ initial non lu");
        }
        self.maybe_apply_settings(&connection).await;

        // Signaux : tout changement de propriété (Device1, MediaTransport1)
        // ou ajout/retrait d'objet (appairage, départ) rafraîchit l'état.
        let properties_rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.DBus.Properties")?
            .member("PropertiesChanged")?
            .build();
        let mut properties =
            zbus::MessageStream::for_match_rule(properties_rule, &connection, None).await?;
        let objects_rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.DBus.ObjectManager")?
            .member("InterfacesAdded")?
            .build();
        let mut added =
            zbus::MessageStream::for_match_rule(objects_rule, &connection, None).await?;
        let objects_rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.DBus.ObjectManager")?
            .member("InterfacesRemoved")?
            .build();
        let mut removed =
            zbus::MessageStream::for_match_rule(objects_rule, &connection, None).await?;
        // Redémarrage de bluetoothd : l'agent enregistré et les réglages
        // de l'adaptateur sont perdus (ils vivent dans le démon). On
        // détecte son retour via NameOwnerChanged pour tout rétablir.
        let owner_rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.DBus")?
            .member("NameOwnerChanged")?
            .arg(0, BLUEZ)?
            .build();
        let mut bluez_owner =
            zbus::MessageStream::for_match_rule(owner_rule, &connection, None).await?;
        // Tick périodique : relit l'état et retente l'application des
        // réglages (auto-réparation, cf. maybe_apply_settings).
        let mut tick = tokio::time::interval(Duration::from_secs(10));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        *self.connection.lock().await = Some(connection.clone());
        tracing::info!("BlueZ connecté : source enceinte Bluetooth active");

        loop {
            tokio::select! {
                Some(message) = properties.next() => {
                    let message = message?;
                    let Ok((interface, changed, _invalidated)) = message
                        .body()
                        .deserialize::<(String, std::collections::HashMap<String, OwnedValue>, Vec<String>)>()
                    else {
                        continue;
                    };
                    match interface.as_str() {
                        "org.bluez.Device1" | "org.bluez.Adapter1" => {
                            // Adapter1 : renommage/visibilité modifiés hors UI.
                            // Device1 : connexion, appairage, trust...
                            // Appairage réussi : l'appareil devient de confiance
                            // — sans cela, chaque connexion entrante exigerait
                            // une autorisation d'agent (rejet si l'agent manque).
                            if interface == "org.bluez.Device1"
                                && changed.get("Paired").cloned().and_then(|v| bool::try_from(v).ok())
                                    == Some(true)
                            {
                                if let Some(address) = message
                                    .header()
                                    .path()
                                    .and_then(|p| address_from_device_path(p.as_str()))
                                {
                                    tracing::info!(address = %address, "appareil appairé : marqué de confiance");
                                    if let Err(err) = self.set_trusted(&address, true).await {
                                        tracing::warn!(error = %err, address = %address, "appareil appairé non marqué de confiance");
                                    }
                                }
                            }
                            if let Err(err) = self.refresh(&connection).await {
                                tracing::warn!(error = %err, "état BlueZ non rafraîchi");
                            }
                        }
                        "org.bluez.MediaTransport1" => {
                            if let Some(path) =
                                message.header().path().map(|p| p.as_str())
                            {
                                self.on_transport_change(path, &changed).await;
                            }
                        }
                        _ => {}
                    }
                    let _ = self.events.send(Event::SourceChanged);
                }
                Some(message) = added.next() => {
                    let _ = message?;
                    if let Err(err) = self.refresh(&connection).await {
                        tracing::warn!(error = %err, "état BlueZ non rafraîchi");
                    }
                    // L'adaptateur vient peut-être d'apparaître (firmware
                    // BT chargé après piondes) : applique les réglages.
                    self.maybe_apply_settings(&connection).await;
                }
                Some(message) = removed.next() => {
                    let _ = message?;
                    if let Err(err) = self.refresh(&connection).await {
                        tracing::warn!(error = %err, "état BlueZ non rafraîchi");
                    }
                }
                Some(message) = bluez_owner.next() => {
                    let message = message?;
                    let Ok((_, old_owner, new_owner)) = message
                        .body()
                        .deserialize::<(String, String, String)>()
                    else {
                        continue;
                    };
                    if !new_owner.is_empty() {
                        tracing::info!("bluetoothd redémarré : réenregistrement de l'agent et des réglages");
                        if let Err(err) = self.register_agent(&connection).await {
                            tracing::warn!(error = %err, "agent BlueZ non réenregistré");
                        }
                        self.state.write().await.settings_applied = false;
                        if let Err(err) = self.refresh(&connection).await {
                            tracing::warn!(error = %err, "état BlueZ non rafraîchi");
                        }
                        self.maybe_apply_settings(&connection).await;
                    } else if !old_owner.is_empty() {
                        tracing::info!("bluetoothd arrêté");
                    }
                }
                _ = tick.tick() => {
                    // Filet de sécurité : sans signal (adaptateur éteint,
                    // rfkill bloquant...), retente l'application des
                    // réglages toutes les 10 s jusqu'à ce qu'elle passe.
                    if let Err(err) = self.refresh(&connection).await {
                        tracing::warn!(error = %err, "état BlueZ non rafraîchi");
                    }
                    self.maybe_apply_settings(&connection).await;
                }
                else => break,
            }
        }
        Ok(())
    }

    /// Applique les réglages de configuration à l'adaptateur.
    /// Applique les réglages persistés à l'adaptateur (au démarrage) :
    /// nom, visibilité, appairage — et allumage (un Pi headless démarre
    /// souvent avec l'adaptateur éteint : sans lui, enceinte invisible).
    /// L'échec de l'allumage est bloquant (Err) : les réglages seront
    /// retentés au prochain événement (adaptateur prêt, tick périodique).
    async fn apply_adapter_settings(
        &self,
        connection: &zbus::Connection,
        config: &Config,
    ) -> Result<(), BluetoothError> {
        let adapter_path = self.discover_adapter(connection).await?;
        let adapter = zbus::Proxy::new(
            connection,
            BLUEZ,
            adapter_path.as_str(),
            "org.bluez.Adapter1",
        )
        .await?;
        self.ensure_powered(&adapter).await?;
        adapter
            .set_property("Alias", config.bluetooth_name.clone())
            .await
            .map_err(zbus::Error::from)?;
        if config.bluetooth_discoverable {
            // Visibilité permanente (timeout 0), cf. set_settings.
            adapter
                .set_property("DiscoverableTimeout", 0u32)
                .await
                .map_err(zbus::Error::from)?;
        }
        adapter
            .set_property("Discoverable", config.bluetooth_discoverable)
            .await
            .map_err(zbus::Error::from)?;
        adapter
            .set_property("Pairable", config.bluetooth_pairable)
            .await
            .map_err(zbus::Error::from)?;
        Ok(())
    }

    /// Applique les réglages persistés dès que l'adaptateur est prêt et
    /// qu'ils ne sont pas encore appliqués. Auto-réparant : au boot du Pi,
    /// le firmware Bluetooth charge APRÈS le démarrage de piondes — le
    /// premier apply échoue (adaptateur absent), et les signaux InterfacesAdded
    /// ou le tick périodique déclenchent la nouvelle tentative.
    async fn maybe_apply_settings(&self, connection: &zbus::Connection) {
        let should_apply = {
            let state = self.state.read().await;
            state.adapter_present && !state.settings_applied
        };
        if !should_apply {
            return;
        }
        let config = self.config.read().await.clone();
        match self.apply_adapter_settings(connection, &config).await {
            Ok(()) => {
                self.state.write().await.settings_applied = true;
                tracing::info!("réglages Bluetooth appliqués à l'adaptateur");
                let _ = self.events.send(Event::SourceChanged);
            }
            Err(err) => {
                tracing::warn!(error = %err, "réglages Bluetooth non appliqués : nouvelle tentative plus tard");
            }
        }
    }

    /// Allume l'adaptateur (Powered) s'il est éteint.
    async fn ensure_powered(&self, adapter: &zbus::Proxy<'_>) -> Result<(), zbus::Error> {
        let powered: bool = adapter.get_property("Powered").await?;
        if !powered {
            tracing::info!("adaptateur Bluetooth éteint : allumage");
            adapter.set_property("Powered", true).await?;
        }
        Ok(())
    }

    /// Trouve le premier adaptateur présent et retourne son chemin.
    async fn discover_adapter(
        &self,
        connection: &zbus::Connection,
    ) -> Result<String, BluetoothError> {
        let objects = self.managed_objects(connection).await?;
        for (path, interfaces) in &objects {
            if interfaces.contains_key("org.bluez.Adapter1") {
                return Ok(path.to_string());
            }
        }
        Err(BluetoothError::AdapterAbsent)
    }

    async fn managed_objects(
        &self,
        connection: &zbus::Connection,
    ) -> Result<zbus::fdo::ManagedObjects, BluetoothError> {
        let object_manager =
            zbus::fdo::ObjectManagerProxy::new(connection, BLUEZ, MANAGED_ROOT).await?;
        Ok(object_manager
            .get_managed_objects()
            .await
            .map_err(zbus::Error::from)?)
    }

    /// Reconstruit l'état observé à partir de BlueZ.
    async fn refresh(&self, connection: &zbus::Connection) -> Result<(), BluetoothError> {
        let objects = self.managed_objects(connection).await?;

        let mut adapter_path = None;
        let mut devices = Vec::new();
        for (path, interfaces) in &objects {
            if interface(interfaces, "org.bluez.Adapter1").is_some() {
                adapter_path = Some(path.to_string());
            }
            let Some(device) = interface(interfaces, "org.bluez.Device1") else {
                continue;
            };
            devices.push(BtDevice {
                address: property_string(device, "Address").unwrap_or_default(),
                name: property_string(device, "Alias")
                    .or_else(|| property_string(device, "Name"))
                    .unwrap_or_default(),
                connected: property_bool(device, "Connected"),
                paired: property_bool(device, "Paired"),
                trusted: property_bool(device, "Trusted"),
                dbus_path: path.to_string(),
            });
        }
        devices.sort_by(|a, b| a.address.cmp(&b.address));

        let mut streaming = None;
        for (path, interfaces) in &objects {
            let Some(transport) = interface(interfaces, "org.bluez.MediaTransport1") else {
                continue;
            };
            if property_string(transport, "State").as_deref() != Some("active") {
                continue;
            }
            // Chemin : /org/bluez/hciX/dev_AA_BB_.../fdN
            let device_path = match path.rsplit_once('/') {
                Some((parent, segment)) if segment.starts_with("fd") => parent,
                _ => path.as_str(),
            };
            if let Some(device) = devices.iter().find(|d| d.dbus_path == device_path) {
                streaming = Some(BtStream {
                    address: device.address.clone(),
                    name: device.name.clone(),
                    codec: transport
                        .get("Codec")
                        .cloned()
                        .and_then(|v| u8::try_from(v).ok())
                        .map(codec_name),
                });
            }
        }

        let mut state = self.state.write().await;
        state.adapter_present = adapter_path.is_some();
        if !adapter_path.is_some() {
            // L'adaptateur a disparu : les réglages devront être
            // réappliqués s'il revient (firmware BT qui charge tard, ...).
            state.settings_applied = false;
        }
        state.adapter_path = adapter_path.clone();
        state.devices = devices;
        if let Some(path) = &adapter_path {
            if let Some(adapter) = objects
                .iter()
                .find(|(p, _)| p.to_string() == *path)
                .and_then(|(_, i)| interface(i, "org.bluez.Adapter1"))
            {
                state.alias = property_string(adapter, "Alias").unwrap_or_default();
                state.address = property_string(adapter, "Address");
                state.powered = property_bool(adapter, "Powered");
                state.discoverable = property_bool(adapter, "Discoverable");
                state.pairable = property_bool(adapter, "Pairable");
            }
        }
        // Le streaming est maintenu par les signaux (transitions) ; le
        // refresh ne l'écrase pas pour éviter de rater un démarrage.
        if streaming.is_some() {
            state.streaming = streaming;
        }
        Ok(())
    }

    /// Transition d'un transport A2DP : « active » = la musique démarre.
    async fn on_transport_change(
        &self,
        path: &str,
        changed: &std::collections::HashMap<String, OwnedValue>,
    ) {
        let Some(state) = changed
            .get("State")
            .cloned()
            .and_then(|v| String::try_from(v).ok())
        else {
            return;
        };
        let device_path = match path.rsplit_once('/') {
            Some((parent, segment)) if segment.starts_with("fd") => parent.to_string(),
            _ => return,
        };
        let address = {
            let state = self.state.read().await;
            state
                .devices
                .iter()
                .find(|d| d.dbus_path == device_path)
                .map(|d| d.address.clone())
        };
        if state == "active" {
            tracing::info!(path = %path, "streaming A2DP démarré");
            let _ = self.events.send(Event::SourceChanged);
            let hook = self.streaming_started_hook.lock().await.clone();
            if let Some(hook) = hook {
                hook();
            }
        } else if let Some(address) = address {
            let mut state = self.state.write().await;
            if state
                .streaming
                .as_ref()
                .is_some_and(|s| s.address == address)
            {
                tracing::info!(path = %path, "streaming A2DP arrêté");
                state.streaming = None;
                let _ = self.events.send(Event::SourceChanged);
            }
        }
    }
}

fn property_string(
    properties: &std::collections::HashMap<String, OwnedValue>,
    key: &str,
) -> Option<String> {
    properties
        .get(key)
        .cloned()
        .and_then(|v| String::try_from(v).ok())
}

fn property_bool(properties: &std::collections::HashMap<String, OwnedValue>, key: &str) -> bool {
    properties
        .get(key)
        .cloned()
        .and_then(|v| bool::try_from(v).ok())
        .unwrap_or(false)
}

/// Extrait l'adresse MAC d'un chemin BlueZ de device :
/// /org/bluez/hci0/dev_E8_78_29_C3_98_CE → E8:78:29:C3:98:CE.
fn address_from_device_path(path: &str) -> Option<String> {
    let mac = path.rsplit('/').next()?.strip_prefix("dev_")?;
    if mac.len() == 17 && mac.bytes().filter(|b| *b == b'_').count() == 5 {
        Some(mac.replace('_', ":"))
    } else {
        None
    }
}

/// Interface BlueZ par nom (les clés sont des OwnedInterfaceName).
fn interface<'a>(
    interfaces: &'a std::collections::HashMap<
        zbus::names::OwnedInterfaceName,
        std::collections::HashMap<String, OwnedValue>,
    >,
    name: &str,
) -> Option<&'a std::collections::HashMap<String, OwnedValue>> {
    interfaces
        .iter()
        .find(|(key, _)| key.to_string() == name)
        .map(|(_, properties)| properties)
}

/// Identifiant A2DP du codec : 0x00 SBC, 0x02 AAC, 0xFF vendor (aptX, LDAC).
fn codec_name(codec: u8) -> String {
    match codec {
        0x00 => String::from("SBC"),
        0x02 => String::from("AAC"),
        0xFF => String::from("vendor (aptX/LDAC)"),
        other => format!("0x{other:02X}"),
    }
}

/// Agent d'appairage BlueZ : NoInputNoOutput, tout est accepté sans
/// confirmation — l'enceinte n'a ni écran ni clavier.
struct PairingAgent;

/// PIN des enceintes en appairage legacy : les adaptateurs sans Secure
/// Simple Pairing (Bluetooth 2.0, dongles CSR clones) forcent l'échange
/// d'un code PIN fixe — « 0000 » est la convention audio.
const LEGACY_PAIRING_PIN: &str = "0000";

#[zbus::interface(name = "org.bluez.Agent1")]
impl PairingAgent {
    async fn release(&self) {}

    async fn request_pin_code(
        &self,
        device: zbus::zvariant::OwnedObjectPath,
    ) -> Result<String, zbus::fdo::Error> {
        // Appairage legacy (adaptateur sans SSP) : fournir le PIN fixe
        // plutôt que de rejeter — sinon l'appairage échoue côté téléphone.
        tracing::info!(
            device = %device,
            pin = LEGACY_PAIRING_PIN,
            "appairage legacy : code PIN fourni"
        );
        Ok(String::from(LEGACY_PAIRING_PIN))
    }

    async fn display_pin_code(&self, _device: zbus::zvariant::OwnedObjectPath, _pin_code: String) {}

    async fn request_passkey(
        &self,
        _device: zbus::zvariant::OwnedObjectPath,
    ) -> Result<u32, zbus::fdo::Error> {
        Err(zbus::fdo::Error::Failed(String::from(
            "passkey non supporté par cette enceinte",
        )))
    }

    async fn display_passkey(
        &self,
        _device: zbus::zvariant::OwnedObjectPath,
        _passkey: u32,
        _entered: u16,
    ) {
    }

    async fn request_confirmation(
        &self,
        _device: zbus::zvariant::OwnedObjectPath,
        _passkey: u32,
    ) -> Result<(), zbus::fdo::Error> {
        Ok(())
    }

    async fn request_authorization(
        &self,
        _device: zbus::zvariant::OwnedObjectPath,
    ) -> Result<(), zbus::fdo::Error> {
        Ok(())
    }

    async fn authorize_service(
        &self,
        _device: zbus::zvariant::OwnedObjectPath,
        _service: String,
    ) -> Result<(), zbus::fdo::Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_names_map_known_codecs() {
        assert_eq!(codec_name(0x00), "SBC");
        assert_eq!(codec_name(0x02), "AAC");
        assert_eq!(codec_name(0xFF), "vendor (aptX/LDAC)");
        assert_eq!(codec_name(0x04), "0x04");
    }
}
