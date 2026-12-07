use axum::response::Html;

/// Sirve el frontend HTML mejorado con sistema de cuentas y mejoras visuales.
///
/// El HTML se lee en tiempo de compilación desde `crates/api/public/index.html`.
/// Incluye:
/// - Autenticación con API key (`X-Api-Key`)
/// - Formulario de creación de enlaces
/// - Listado de enlaces creados con su estado (activo/expirado)
/// - Panel de estadísticas de clicks por enlace
/// - Diseño responsivo con modo claro/oscuro
const HOME: &str = include_str!("../../public/index.html");

pub async fn home() -> Html<&'static str> {
    Html(HOME)
}
