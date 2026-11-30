use rodio::source::{SineWave, Source};
use rodio::{DeviceSinkBuilder, Player};
use std::error::Error;
use std::time::Duration;

fn tocar(player: &Player, frecuencia: f32, duracion_ms: u64) {
    let tono = SineWave::new(frecuencia)
        .take_duration(Duration::from_millis(duracion_ms))
        .amplify(0.20); // volumen

    player.append(tono);
}

fn main() -> Result<(), Box<dyn Error>> {
    // `salida` debe seguir viva mientras suena el audio
    let salida = DeviceSinkBuilder::open_default_sink()?;
    let player = Player::connect_new(salida.mixer());

    tocar(&player, 440.0, 500);  // La4
    tocar(&player, 523.25, 500); // Do5
    tocar(&player, 659.25, 500); // Mi5

    player.sleep_until_end(); // espera a que terminen
    Ok(())
}