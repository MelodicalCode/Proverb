use tauri::{Manager, WindowEvent};

fn logical_size(width: u32, height: u32, scale: f64) -> Option<[f64; 2]> {
    if width == 0 || height == 0 || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    Some([width as f64 / scale, height as f64 / scale])
}

fn valid_size(size: [f64; 2]) -> bool {
    size.iter().all(|value| value.is_finite() && *value > 0.0)
}

pub fn install(app: &tauri::App) -> tauri::Result<()> {
    let Some(window) = app.get_webview_window("main") else { return Ok(()) };
    if let Some(size) = crate::server::load_settings().window_size.filter(|size| valid_size(*size)) {
        window.set_size(tauri::LogicalSize::new(size[0], size[1]))?;
    }
    let handle = window.clone();
    window.on_window_event(move |event| {
        let size = match event {
            WindowEvent::Resized(size) => Some(*size),
            WindowEvent::CloseRequested { .. } => handle.inner_size().ok(),
            _ => None,
        };
        let Some(size) = size else { return };
        if let Ok(scale) = handle.scale_factor() {
            if let Some(size) = logical_size(size.width, size.height, scale) {
                if let Err(error) = crate::server::save_window_size(size) {
                    log::warn!("Could not save window size: {error}");
                }
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_sizes_round_trip_at_fractional_and_integer_scale() {
        for scale in [1.0, 1.25, 2.0] {
            let physical = tauri::LogicalSize::new(800.0, 600.0).to_physical::<u32>(scale);
            assert_eq!(logical_size(physical.width, physical.height, scale), Some([800.0, 600.0]));
        }
    }

    #[test]
    fn minimized_or_invalid_sizes_do_not_replace_saved_dimensions() {
        assert_eq!(logical_size(0, 600, 1.0), None);
        assert_eq!(logical_size(800, 0, 1.0), None);
        assert_eq!(logical_size(800, 600, 0.0), None);
        assert!(!valid_size([f64::NAN, 600.0]));
        assert!(!valid_size([-1.0, 600.0]));
    }
}
