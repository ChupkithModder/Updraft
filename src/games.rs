//! Telling games from other programs. They need longer presses, never sit still and share nothing about their screen.
use crate::uia::{class_of, path_of, Win};

/// Told by the engine that made it, or by where it is installed.
pub fn is_game(h: Win) -> bool {
    game(&class_of(h), &path_of(h))
}

fn game(class: &str, path: &str) -> bool {
    let path = path.to_lowercase().replace('\\', "/");
    let exe = path.rsplit('/').next().unwrap_or("");
    // Tools that are built like games, or live next to them.
    if ["editor", "studio", "launcher", "steam", "helper", "blender", "unity.exe", "unityhub", "crash", "wallpaper"].iter().any(|t| exe.contains(t)) {
        return false;
    }
    let made = ["UnityWndClass", "UnrealWindow", "SDL_app", "GLFW30", "LWJGL", "WINDOWSCLIENT", "Valve001", "YYGameMakerYY", "Engine", "GLUT", "raylib"];
    let kept = ["/steamapps/common/", "/xboxgames/", "/riot games/", "/roblox/versions/"];
    // Steam on Linux names the windows of Windows games like this.
    made.contains(&class) || class.starts_with("steam_app_") || kept.iter().any(|k| path.contains(k))
}

#[cfg(test)]
mod tests {
    #[test]
    fn tells_games_from_the_tools_beside_them() {
        let g = super::game;
        assert!(g("UnityWndClass", r"C:\Games\Bean\Bean.exe"));
        assert!(g("WindowsForms10.Window.8.app.0.1", r"D:\SteamLibrary\steamapps\common\Terraria\Terraria.exe"));
        assert!(g("WINDOWSCLIENT", r"C:\Users\x\AppData\Local\Roblox\Versions\v\RobloxPlayerBeta.exe"));
        assert!(g("hollow_knight", "/home/x/.steam/steam/steamapps/common/Hollow Knight/hollow_knight"));
        assert!(!g("Qt5QWindowIcon", r"C:\Users\x\AppData\Local\Roblox\Versions\v\RobloxStudioBeta.exe"));
        assert!(!g("UnrealWindow", r"C:\Program Files\Epic Games\UE_5.8\Engine\Binaries\Win64\UnrealEditor.exe"));
        assert!(!g("SDL_app", r"C:\Program Files (x86)\Steam\steamwebhelper.exe"));
        assert!(!g("Chrome_WidgetWin_1", r"C:\Program Files\Google\Chrome\Application\chrome.exe"));
    }
}
