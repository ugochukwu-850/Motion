use leptos::prelude::*;

use crate::components::audio_monitor::AudioMonitor;
use crate::components::theme_mode::ThemeMode;
use crate::components::theme_toggle::ThemeToggle;

#[component]
pub fn App() -> impl IntoView {
    let theme_mode = ThemeMode::init();

    Effect::new(move |_| {
        let is_dark = theme_mode.is_dark();
        let document = web_sys::window()
            .and_then(|w| w.document())
            .expect("should have document");
        let html = document
            .document_element()
            .expect("should have html element");
        let class_list = html.class_list();
        if is_dark {
            class_list.add_1("dark").ok();
        } else {
            class_list.remove_1("dark").ok();
        }
    });

    view! {
        <main class="min-h-screen bg-background text-foreground transition-colors duration-300">
            <div class="fixed top-4 right-4 z-50">
                <ThemeToggle />
            </div>

            <div class="flex min-h-screen items-center justify-center p-8">
                <div class="w-full max-w-md space-y-6">
                    <div class="space-y-1 text-center">
                        <h1 class="text-2xl font-bold text-foreground">Motion</h1>
                        <p class="text-sm text-muted-foreground">"Live audio level monitor"</p>
                    </div>

                    <AudioMonitor />
                </div>
            </div>
        </main>
    }
}
