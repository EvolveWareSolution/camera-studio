use crate::config::{config_dir, write_private};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Layer {
    pub id: u32,
    /// camera, screen, text, image, web, chat, background, lowerthird
    pub kind: String,
    /// Text, file path or URL depending on the kind.
    pub value: String,
    /// Position and size as fractions of the canvas.
    pub rect: [f32; 4],
    pub visible: bool,
    pub grouped: bool,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Scene {
    pub name: String,
    pub layers: Vec<Layer>,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Scenes(pub Vec<Scene>);

fn layer(id: u32, kind: &str, value: &str, rect: [f32; 4]) -> Layer {
    Layer { id, kind: kind.into(), value: value.into(), rect, visible: true, grouped: false }
}
const FULL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

impl Default for Scenes {
    fn default() -> Self {
        let s = |name: &str, layers| Scene { name: name.into(), layers };
        Scenes(vec![
            s("Camera", vec![layer(1, "camera", "0", FULL)]),
            s("Screen + camera", vec![layer(2, "screen", "", FULL), layer(3, "camera", "0", [0.72, 0.70, 0.26, 0.28])]),
            s("Split video", vec![layer(4, "camera", "0", [0.0, 0.0, 0.5, 1.0]), layer(5, "camera", "1", [0.5, 0.0, 0.5, 1.0])]),
            s("Starting soon", vec![layer(6, "text", "Starting soon", [0.1, 0.4, 0.8, 0.2])]),
            s("Be right back", vec![layer(7, "text", "Be right back", [0.1, 0.4, 0.8, 0.2])]),
        ])
    }
}

impl Scenes {
    pub fn load() -> Self {
        std::fs::read_to_string(config_dir().join("scenes.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }
    pub fn save(&self) {
        let _ = write_private(&config_dir().join("scenes.json"), serde_json::to_string_pretty(self).unwrap().as_bytes());
    }
    pub fn get_mut(&mut self, name: &str) -> Option<&mut Scene> {
        self.0.iter_mut().find(|s| s.name == name)
    }
    pub fn new_scene(&mut self) -> String {
        let name = (1..).map(|i| format!("Scene {i}")).find(|n| self.0.iter().all(|s| &s.name != n)).unwrap();
        self.0.push(Scene { name: name.clone(), layers: vec![layer(self.next_id(), "camera", "0", FULL)] });
        self.save();
        name
    }
    fn next_id(&self) -> u32 {
        self.0.iter().flat_map(|s| &s.layers).map(|l| l.id).max().unwrap_or(0) + 1
    }
    pub fn add_layer(&mut self, scene: &str, kind: &str, value: &str) {
        let rect = match kind {
            "background" => FULL,
            "camera" => [0.65, 0.05, 0.32, 0.32],
            "lowerthird" => [0.05, 0.76, 0.55, 0.16],
            "chat" => [0.68, 0.35, 0.30, 0.60],
            "web" => [0.0, 0.0, 1.0, 1.0],
            "image" => [0.05, 0.05, 0.25, 0.25],
            _ => [0.2, 0.1, 0.6, 0.15],
        };
        let l = layer(self.next_id(), kind, value, rect);
        if let Some(s) = self.get_mut(scene) {
            // Backgrounds go underneath everything.
            if kind == "background" {
                s.layers.insert(0, l)
            } else {
                s.layers.push(l)
            }
        }
        self.save();
    }
    /// Move a layer; grouped layers move together.
    pub fn move_layer(&mut self, scene: &str, id: u32, dx: f32, dy: f32) {
        if let Some(s) = self.get_mut(scene) {
            let group = s.layers.iter().any(|l| l.id == id && l.grouped);
            for l in s.layers.iter_mut().filter(|l| l.id == id || (group && l.grouped)) {
                l.rect[0] = (l.rect[0] + dx).clamp(-l.rect[2] * 0.9, 0.98);
                l.rect[1] = (l.rect[1] + dy).clamp(-l.rect[3] * 0.9, 0.98);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn grouped_layers_move_together_and_ids_are_unique() {
        let mut s = Scenes::default();
        for l in &mut s.get_mut("Split video").unwrap().layers {
            l.grouped = true;
        }
        s.move_layer("Split video", 4, 0.1, 0.0);
        let l = &s.get_mut("Split video").unwrap().layers;
        assert!((l[0].rect[0] - 0.1).abs() < 1e-6 && (l[1].rect[0] - 0.6).abs() < 1e-6);
        assert_eq!(s.next_id(), 8);
    }
}
