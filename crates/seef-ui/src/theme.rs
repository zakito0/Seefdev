use gpui::Rgba;
use seef_api::ColorToken;

pub fn to_gpui_rgba(token: ColorToken) -> Rgba {
    let [r, g, b, a] = token.to_f32_rgba();
    Rgba { r, g, b, a }
}
