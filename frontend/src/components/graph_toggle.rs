//! The navbar switch between text mode and graph mode (card #303).
//!
//! A graph icon followed by a toggle switch, left of the search box. It is one
//! `<button role="switch">`, so the icon is part of the click target, a
//! screen reader announces it as an on/off switch, and `aria-checked` says
//! which way it is set. There was no toggle component in the app before this
//! one; the switch's look is plain CSS (`.graph-switch` in `style.css`).
//!
//! Flipping it navigates between `/boards/:slug` and `/boards/:slug/graph`.
//! Both are children of the same parent route, so `BoardView` — and with it
//! the board's data, its event stream and the search box's query — stays
//! mounted; only the mode changes.

use leptos::prelude::*;
use leptos_router::NavigateOptions;
use leptos_router::hooks::use_navigate;

use crate::graph::{BoardMode, BoardModeContext};

#[component]
pub fn GraphToggle(board_slug: RwSignal<String>) -> AnyView {
    // caps monomorphization at this boundary — see CardVersionActions doc comment in history_panel.rs
    let mode = expect_context::<BoardModeContext>();
    // `use_navigate` returns a closure that is not `Copy`; a `StoredValue`
    // gives the click handler a `Copy` handle to it instead of a clone.
    let navigate = StoredValue::new(use_navigate());

    // Tracked read for the bindings; `try_get` because the memo belongs to
    // `BoardView` and a binding can run while the page unmounts.
    let in_graph = move || mode.0.try_get() == Some(BoardMode::Graph);

    let flip = move |_: web_sys::MouseEvent| {
        let next = mode.now().toggled();
        let url = next.board_path(&board_slug.get_untracked());
        navigate.with_value(|nav| nav(&url, NavigateOptions::default()));
    };

    view! {
        <button
            class="graph-toggle"
            type="button"
            role="switch"
            aria-checked=move || in_graph().to_string()
            aria-label="Graph view"
            title=move || if in_graph() { "Show the board as cards" } else { "Show the board's links as a graph" }
            on:click=flip
        >
            // The graph mode's own picture, in miniature: three equal cards,
            // one leading to two, drawn as outlines (`style.css`).
            //
            // Geometry, in the 18×18 viewBox. Each card is 6.5 × 4.1, so its
            // centre is (x + 3.25, y + 2.05): the top card's centre is
            // (9, 4.67) and the bottom two's are (4, 13.33) and (14, 13.33).
            // Those three points are 10 apart in every direction — the
            // bottom pair 14 − 4 = 10, and each slanted side √(5² + 8.66²) =
            // 10, because 8.66 is 10 × √3⁄2, the height of an equilateral
            // triangle of side 10 — so the icon is balanced however it is
            // read.
            //
            // Each line runs along the axis from the top card's centre to a
            // bottom card's centre, trimmed where that axis leaves the cards:
            // it starts at the top card's bottom edge (y = 2.62 + 4.1 = 6.72)
            // and ends at the bottom card's top edge (y = 11.28). That is how
            // the graph itself draws a link — centre to centre, clipped to
            // the cards' borders (`graph::layout::clipped_segment`). Along the
            // left axis, x falls 5 for every 8.66 of y, so at y = 6.72 it is
            // 9 − 5 × (6.72 − 4.67) ⁄ 8.66 ≈ 7.82, and at y = 11.28 ≈ 5.18;
            // the right line is the mirror image about x = 9.
            <svg
                class="graph-toggle-icon"
                width="18"
                height="18"
                viewBox="0 0 18 18"
                aria-hidden="true"
            >
                <rect x="5.75" y="2.62" width="6.5" height="4.1" rx="1.1" />
                <rect x="0.75" y="11.28" width="6.5" height="4.1" rx="1.1" />
                <rect x="10.75" y="11.28" width="6.5" height="4.1" rx="1.1" />
                <line x1="7.82" y1="6.72" x2="5.18" y2="11.28" />
                <line x1="10.18" y1="6.72" x2="12.82" y2="11.28" />
            </svg>
            <span class="graph-switch" aria-hidden="true">
                <span class="graph-switch-thumb"></span>
            </span>
        </button>
    }
    .into_any()
}
