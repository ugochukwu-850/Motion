use leptos::prelude::*;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::spawn_local;

use crate::services::audio::{
    self, AudioDevice, AudioSource, AudioStatus, MeetingPhase, MeetingSnapshot, SourceStatus,
};

const ACTIVE_RMS: f32 = 0.003;

fn live_source_status(level: f32, frames_received: u64) -> SourceStatus {
    SourceStatus {
        level,
        active: level >= ACTIVE_RMS,
        frames_received,
        ..Default::default()
    }
}

fn level_color(level: f32) -> &'static str {
    if level < 0.2 {
        "bg-emerald-500"
    } else if level < 0.5 {
        "bg-amber-500"
    } else {
        "bg-red-500"
    }
}

#[component]
fn LevelMeter(#[prop(into)] label: String, level: Signal<f32>) -> impl IntoView {
    // Perceptual scaling: sqrt of RMS, so speech sits in a readable range.
    let percent = Memo::new(move |_| {
        ((level.get().max(0.0)).sqrt() * 140.0)
            .round()
            .clamp(0.0, 100.0) as i32
    });
    let color = Memo::new(move |_| level_color(level.get()));

    view! {
        <div class="space-y-1.5">
            <div class="flex items-center justify-between text-sm">
                <span class="text-muted-foreground">{label}</span>
                <span class="font-mono text-xs text-muted-foreground tabular-nums">
                    {move || format!("{}%", percent.get())}
                </span>
            </div>
            <div class="h-2 w-full overflow-hidden rounded-full bg-muted">
                <div
                    class=move || {
                        format!("h-full rounded-full transition-[width] duration-75 ease-out {}", color.get())
                    }
                    style=move || format!("width: {}%", percent.get())
                ></div>
            </div>
        </div>
    }
}

#[component]
fn SourcePanel(#[prop(into)] label: String, status: Signal<SourceStatus>) -> impl IntoView {
    let level = Signal::derive(move || status.get().level);

    view! {
        <div class="space-y-2">
            <div class="flex items-center justify-between">
                <span class="text-sm font-medium text-card-foreground">{label}</span>
                <span class="flex items-center gap-1.5 text-xs text-muted-foreground">
                    <span
                        class=move || {
                            if status.get().active {
                                "size-2 rounded-full bg-emerald-500"
                            } else {
                                "size-2 rounded-full bg-zinc-400 dark:bg-zinc-600"
                            }
                        }
                    ></span>
                    {move || if status.get().active { "Active" } else { "Inactive" }}
                </span>
            </div>

            <LevelMeter label="Level" level=level />

            <div class="flex items-center justify-between text-xs">
                <span class="text-muted-foreground">"Speech"</span>
                <span class=move || {
                    if status.get().speech {
                        "font-medium text-emerald-600 dark:text-emerald-400"
                    } else {
                        "text-muted-foreground"
                    }
                }>{move || if status.get().speech { "Yes" } else { "No" }}</span>
            </div>

            <div class="flex items-center justify-between text-xs">
                <span class="text-muted-foreground">"Audio frames"</span>
                <span class="font-mono text-muted-foreground tabular-nums">
                    {move || status.get().frames_received.to_string()}
                </span>
            </div>
        </div>
    }
}

#[component]
fn MeetingPanel(meeting: Signal<MeetingSnapshot>) -> impl IntoView {
    view! {
        <div class="rounded-md border border-border bg-muted/40 p-4">
            <div class="flex items-center justify-between">
                <span class="text-sm font-medium text-card-foreground">"Meeting"</span>
                <span class=move || {
                    match meeting.get().phase {
                        MeetingPhase::Idle => "rounded-full px-2 py-0.5 text-xs font-medium bg-muted text-muted-foreground",
                        MeetingPhase::Candidate => "rounded-full px-2 py-0.5 text-xs font-medium bg-amber-500/10 text-amber-600 dark:text-amber-400",
                        MeetingPhase::Active => "rounded-full px-2 py-0.5 text-xs font-medium bg-emerald-500/10 text-emerald-600 dark:text-emerald-400",
                    }
                }>{move || meeting.get().phase.label()}</span>
            </div>
            <div class="mt-2 flex items-center justify-between text-xs">
                <span class="text-muted-foreground">"Confidence"</span>
                <span class="font-mono text-muted-foreground tabular-nums">
                    {move || format!("{}%", (meeting.get().confidence * 100.0).round() as i32)}
                </span>
            </div>
        </div>
    }
}

#[component]
pub fn AudioMonitor() -> impl IntoView {
    let status = RwSignal::new(AudioStatus::default());
    let devices = RwSignal::new(Vec::<AudioDevice>::new());
    let running = RwSignal::new(false);
    let error = RwSignal::new(Option::<String>::None);
    let loading = RwSignal::new(true);

    spawn_local(async move {
        match audio::list_devices().await {
            Ok(list) => {
                devices.set(list);
                error.set(None);
            }
            Err(e) => error.set(Some(e)),
        }
        loading.set(false);
    });

    let poll = Closure::wrap(Box::new(move || {
        spawn_local(async move {
            match audio::get_levels().await {
                Ok(levels) => {
                    status.set(AudioStatus {
                        microphone: live_source_status(levels.microphone, levels.microphone_frames),
                        system_output: live_source_status(
                            levels.system_output,
                            levels.system_output_frames,
                        ),
                        meeting: MeetingSnapshot::default(),
                    });
                    error.set(None);
                }
                Err(e) => error.set(Some(format!("Unable to read audio levels: {e}"))),
            }
        });
    }) as Box<dyn FnMut()>);

    let interval = window()
        .set_interval_with_callback_and_timeout_and_arguments_0(poll.as_ref().unchecked_ref(), 100);
    std::mem::forget(poll);

    on_cleanup(move || {
        if let Ok(id) = interval {
            window().clear_interval_with_handle(id);
        }
    });

    let toggle = move |_| {
        let was_running = running.get_untracked();

        spawn_local(async move {
            let result = if was_running {
                audio::stop_capture().await
            } else {
                audio::start_capture().await
            };

            match result {
                Ok(()) => {
                    running.set(!was_running);
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };

    let mic_status = Signal::derive(move || status.get().microphone);
    let system_status = Signal::derive(move || status.get().system_output);
    let meeting = Signal::derive(move || status.get().meeting);

    view! {
        <div class="rounded-lg border border-border bg-card p-6 shadow-sm">
            <div class="flex items-start justify-between gap-4">
                <div>
                    <h2 class="text-lg font-semibold text-card-foreground">"Audio monitor"</h2>
                    <p class="mt-1 text-sm text-muted-foreground">
                        "Live activity, speech and meeting detection."
                    </p>
                </div>
                <button
                    type="button"
                    class=move || {
                        let base = "inline-flex h-9 shrink-0 items-center justify-center rounded-md px-4 text-sm font-medium transition-colors cursor-pointer";
                        if running.get() {
                            format!("{base} bg-red-500 text-white hover:bg-red-600")
                        } else {
                            format!("{base} bg-primary text-primary-foreground hover:bg-primary/90")
                        }
                    }
                    on:click=toggle
                >
                    {move || if running.get() { "Stop" } else { "Start" }}
                </button>
            </div>

            <Show when=move || error.get().is_some()>
                <div class="mt-4 rounded-md border border-red-500/30 bg-red-500/10 px-3 py-2 text-sm text-red-600 dark:text-red-400">
                    {move || error.get().unwrap_or_default()}
                </div>
            </Show>

            <div class="mt-6 space-y-5">
                <SourcePanel label="Microphone" status=mic_status />
                <SourcePanel label="System audio" status=system_status />
            </div>

            <div class="mt-5">
                <MeetingPanel meeting=meeting />
            </div>

            <div class="mt-6 space-y-2">
                <h3 class="text-sm font-medium text-muted-foreground">"Devices"</h3>
                <Show
                    when=move || !loading.get()
                    fallback=|| {
                        view! {
                            <p class="text-sm text-muted-foreground">"Loading devices…"</p>
                        }
                    }
                >
                    <Show
                        when=move || !devices.get().is_empty()
                        fallback=|| {
                            view! {
                                <p class="text-sm text-muted-foreground">"No audio devices found."</p>
                            }
                        }
                    >
                        <ul class="divide-y divide-border rounded-md border border-border">
                            {move || {
                                devices
                                    .get()
                                    .into_iter()
                                    .map(|d| {
                                        view! {
                                            <li class="flex items-center justify-between gap-3 px-3 py-2">
                                                <span class="min-w-0 truncate text-sm text-card-foreground">
                                                    {d.name.clone()}
                                                </span>
                                                <span class=move || {
                                                    match d.source {
                                                        AudioSource::Microphone => {
                                                            "shrink-0 rounded-full px-2 py-0.5 text-xs font-medium bg-emerald-500/10 text-emerald-600 dark:text-emerald-400"
                                                        }
                                                        AudioSource::SystemOutput => {
                                                            "shrink-0 rounded-full px-2 py-0.5 text-xs font-medium bg-sky-500/10 text-sky-600 dark:text-sky-400"
                                                        }
                                                    }
                                                }>{d.source.label()}</span>
                                            </li>
                                        }
                                    })
                                    .collect_view()
                            }}
                        </ul>
                    </Show>
                </Show>
            </div>
        </div>
    }
}
