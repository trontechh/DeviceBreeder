#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::Result;
use std::{sync::mpsc, time::Duration};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    window::WindowBuilder,
};
use wry::{NewWindowResponse, WebViewBuilder};

fn local_page(url: &str, root: &str) -> bool {
    url == root
        || url
            .strip_prefix(root)
            .is_some_and(|suffix| suffix.starts_with('#'))
}

fn main() -> Result<()> {
    let event_loop = EventLoop::new();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let (ready, startup) = mpsc::channel();
    let mut server = runtime.spawn(devicebreeder::serve_desktop(ready));
    let service = match startup.recv_timeout(Duration::from_secs(60)) {
        Ok(service) => Ok(service),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            let cause = match runtime.block_on(&mut server) {
                Ok(Err(error)) => format!("{error:#}"),
                Err(error) => error.to_string(),
                Ok(Ok(())) => "The local service exited during startup.".to_string(),
            };
            Err(cause)
        }
        Err(_) => Err("The local service took too long to start.".to_string()),
    };
    let window = WindowBuilder::new();
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    let window = window.with_window_icon(Some(tao::window::Icon::from_rgba(
        include_bytes!("../window.rgba").to_vec(),
        64,
        64,
    )?));
    let window = window
        .with_title("DeviceBreeder")
        .with_inner_size(LogicalSize::new(1270.0, 820.0))
        .with_min_inner_size(LogicalSize::new(740.0, 560.0))
        .build(&event_loop)?;
    let builder = WebViewBuilder::new().with_new_window_req_handler(|_, _| NewWindowResponse::Deny);
    let (builder, handle) = match service {
        Ok((port, handle)) => {
            let root = format!("http://127.0.0.1:{port}/");
            (
                builder
                    .with_url(&root)
                    .with_navigation_handler(move |url| local_page(&url, &root)),
                Some(handle),
            )
        }
        Err(message) => {
            eprintln!("{message}");
            let message = message
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            (builder.with_html(format!(r#"<!doctype html><meta charset="utf-8">
                <style>body {{ background:#0b1930; color:#ebf5ff; font:16px system-ui; padding:9%; }}</style>
                <h1>DeviceBreeder could not start</h1><p>{message}</p>"#)),None)
        }
    };
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let webview = builder.build(&window)?;
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        let container = window
            .default_vbox()
            .context("GTK window has no default container")?;
        builder.build_gtk(container)?
    };

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if let Event::WindowEvent {
            window_id,
            event: WindowEvent::CloseRequested,
            ..
        } = event
            && window_id == window.id()
        {
            if server.is_finished()
                || handle
                    .as_ref()
                    .is_none_or(|service| runtime.block_on(service.prepare_close()))
            {
                *control_flow = ControlFlow::Exit;
            } else {
                let _ = webview
                    .evaluate_script("window.dispatchEvent(new Event('devicebreeder-busy'))");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restrict_navigation_to_the_local_ui() {
        let root = "http://127.0.0.1:1234/";
        assert!(local_page(root, root));
        assert!(local_page("http://127.0.0.1:1234/#history", root));
        for url in [
            "https://example.org/",
            "file:///etc/hosts",
            "http://127.0.0.1:1234/api/state",
            "http://127.0.0.1:12340/",
            "http://127.0.0.1:1234@example.org/",
        ] {
            assert!(!local_page(url, root));
        }
    }
}
