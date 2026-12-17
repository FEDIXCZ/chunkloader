//! Host-only test doubles for the Pumpkin boundary; task orchestration remains production code.
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    sync::{Arc, Mutex},
};

pub mod fs {
    use super::*;
    use std::io::{Error, ErrorKind, Result};
    static FILES: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());
    pub fn clear() {
        FILES.lock().unwrap().clear();
    }
    pub fn write(path: impl AsRef<std::path::Path>, text: impl AsRef<[u8]>) -> Result<()> {
        FILES.lock().unwrap().insert(
            path.as_ref().to_string_lossy().into(),
            String::from_utf8_lossy(text.as_ref()).into(),
        );
        Ok(())
    }
    pub fn read_to_string(path: impl AsRef<std::path::Path>) -> Result<String> {
        FILES
            .lock()
            .unwrap()
            .get(path.as_ref().to_string_lossy().as_ref())
            .cloned()
            .ok_or_else(|| Error::from(ErrorKind::NotFound))
    }
    pub fn remove_file(path: impl AsRef<std::path::Path>) -> Result<()> {
        FILES
            .lock()
            .unwrap()
            .remove(path.as_ref().to_string_lossy().as_ref());
        Ok(())
    }
    pub fn rename(
        from: impl AsRef<std::path::Path>,
        to: impl AsRef<std::path::Path>,
    ) -> Result<()> {
        let value = read_to_string(&from)?;
        remove_file(from)?;
        write(to, value)
    }
}

#[derive(Default)]
pub struct Host {
    pub generated: BTreeSet<(i32, i32)>,
    pub loaded: BTreeSet<(i32, i32)>,
    pub fail_load: BTreeSet<(i32, i32)>,
    pub loads: Vec<(i32, i32, bool)>,
    pub deletes: Vec<(i32, i32)>,
    pub messages: Vec<String>,
    pub players: u32,
    pub mspt: f64,
}

#[derive(Clone, Default)]
pub struct World(pub Arc<Mutex<Host>>);
impl World {
    pub async fn is_chunk_generated(&self, x: i32, z: i32) -> bool {
        self.0.lock().unwrap().generated.contains(&(x, z))
    }
    pub fn is_chunk_loaded(&self, x: i32, z: i32) -> bool {
        self.0.lock().unwrap().loaded.contains(&(x, z))
    }
    pub async fn load_chunk(&self, x: i32, z: i32, generate: bool) -> Option<Chunk> {
        let mut h = self.0.lock().unwrap();
        h.loads.push((x, z, generate));
        if h.fail_load.contains(&(x, z)) || (!generate && !h.generated.contains(&(x, z))) {
            return None;
        }
        h.generated.insert((x, z));
        Some(Chunk)
    }
    pub async fn delete_chunk(&self, x: i32, z: i32) -> bool {
        let mut h = self.0.lock().unwrap();
        h.deletes.push((x, z));
        if h.loaded.contains(&(x, z)) {
            return false;
        }
        h.generated.remove(&(x, z))
    }
}
pub struct Chunk;

pub struct Server(pub World);
impl Server {
    pub fn get_world_by_name(&self, _: &str) -> Option<World> {
        Some(self.0.clone())
    }
    pub fn get_player_count(&self) -> u32 {
        self.0.0.lock().unwrap().players
    }
    pub fn get_mspt(&self) -> f64 {
        self.0.0.lock().unwrap().mspt
    }
    pub fn get_player_by_uuid(&self, id: uuid::Uuid) -> Option<Player> {
        let _ = (id.high, id.low);
        Some(Player(self.0.clone()))
    }
}
pub struct Player(World);
impl Player {
    pub fn get_locale(&self) -> String {
        "en_us".into()
    }
    pub fn send_system_message(&self, text: TextComponent, _: bool) {
        self.0.0.lock().unwrap().messages.push(text.0);
    }
}
pub struct TextComponent(String);
impl TextComponent {
    pub fn text(text: &str) -> Self {
        Self(text.to_owned())
    }
}
pub mod uuid {
    pub struct Uuid {
        pub high: u64,
        pub low: u64,
    }
}
pub mod scheduler {
    use super::*;
    pub fn schedule_repeating_task<F: Future<Output = ()>>(
        _: u64,
        _: u64,
        _: fn(Server) -> F,
    ) -> u32 {
        1
    }
    pub fn cancel_task(_: u32) {}
}

pub mod display {
    use super::*;
    use crate::task::Starter;
    /// Bar updates as (world, percent, title), and hidden worlds.
    pub static SHOWN: Mutex<Vec<(String, u32, String)>> = Mutex::new(Vec::new());
    pub static HIDDEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
    pub async fn show(
        _: &Server,
        world: &str,
        starter: Starter,
        fraction: f32,
        title: &crate::lang::Msg,
        _: crate::config::BarColor,
    ) {
        if starter.is_some() {
            SHOWN.lock().unwrap().push((
                world.into(),
                (fraction * 100.0).round() as u32,
                title.to_string(),
            ));
        }
    }
    pub fn hide(world: &str) {
        HIDDEN.lock().unwrap().push(world.into());
    }
}
