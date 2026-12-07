use lanvox_proto::{NetworkMode, RoomTicket};

#[tauri::command]
fn generate_room_ticket(room_name: String, mode: String) -> Result<String, String> {
    let parsed_mode = match mode.as_str() {
        "easytier" => NetworkMode::EasyTier,
        "tailscale" => NetworkMode::Tailscale,
        "docker" => NetworkMode::Docker,
        other => return Err(format!("unsupported mode: {other}")),
    };
    let ticket = RoomTicket::generate(parsed_mode, room_name);
    ticket.to_uri().map_err(|e| e.to_string())
}

pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![generate_room_ticket])
        .run(tauri::generate_context!())
        .expect("error while running LanVox desktop application");
}
