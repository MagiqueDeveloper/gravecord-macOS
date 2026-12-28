//! The catalog only lays out and requests artwork for the current page.
use super::*;
use gpui::StyledImage;

const PER_PAGE: usize = 6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Filter {
    #[default]
    All,
    Dark,
    Light,
    Transparent,
}

impl Filter {
    const ALL: [Self; 4] = [Self::All, Self::Dark, Self::Light, Self::Transparent];
    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::Transparent => "Transparent",
        }
    }
    fn matches(self, entry: &StoreEntry, query: &str) -> bool {
        if self != Self::All
            && !entry
                .tags
                .iter()
                .any(|t| t.eq_ignore_ascii_case(self.label()))
        {
            return false;
        }
        query.is_empty()
            || [&entry.name, &entry.author, &entry.description]
                .into_iter()
                .chain(entry.tags.iter())
                .any(|field| field.to_lowercase().contains(query))
    }
}

fn clear_search(cx: &mut Context<Root>, editor: &Entity<Editor>) {
    editor.update(cx, |e, cx| {
        e.set_text("");
        cx.notify();
    });
    UI_STATE.with(|s| {
        let mut st = s.borrow_mut();
        st.store_page = 0;
    });
    cx.notify();
}

fn store_search(cx: &mut Context<Root>) -> Entity<Editor> {
    UI_STATE.with(|s| {
        let mut st = s.borrow_mut();
        if let Some(ed) = &st.store_search {
            return ed.clone();
        }
        let ed = cx.new(|cx| {
            let mut e = Editor::search(editor_style(), cx);
            e.set_keeps_text(true);
            e.set_spellcheck(false);
            e.set_tab_stop(true, cx);
            e.set_placeholder("Search by theme, author or tag".to_owned());
            e
        });
        cx.subscribe(&ed, |_, _, event: &EditorEvent, cx| {
            if matches!(event, EditorEvent::Edited) {
                UI_STATE.with(|s| s.borrow_mut().store_page = 0);
                cx.notify();
            }
        })
        .detach();
        st.store_search = Some(ed.clone());
        ed
    })
}

fn pager(id: &'static str, page: usize, pages: usize, cx: &mut Context<Root>) -> gpui::Div {
    let mut nav = row().gap(px(9.)).justify_center();
    for (label, target) in [
        ("Previous", page.checked_sub(1)),
        ("Next", (page + 1 < pages).then_some(page + 1)),
    ] {
        if label == "Next" {
            nav = nav.child(subtle(format!("{} / {pages}", page + 1)).text_size(px(13.)));
        }
        let symbol = if label == "Next" {
            "plugin_chevron_right"
        } else {
            "chevron_small_left"
        };
        nav = if let Some(next) = target {
            nav.child(
                control(format!("{id}-{label}"))
                    .size(px(30.))
                    .rounded(px(7.))
                    .bg(color("--background-mod-subtle"))
                    .hover(|s| s.bg(color("--background-mod-strong")))
                    .child(icon(symbol, 18., "--interactive-icon-default"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        UI_STATE.with(|s| s.borrow_mut().store_page = next);
                        this.themes_top();
                        cx.notify();
                    })),
            )
        } else {
            nav.child(
                div()
                    .size(px(30.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(0.45)
                    .child(icon(symbol, 18., "--text-muted")),
            )
        };
    }
    nav
}

impl Root {
    pub(super) fn request_catalog(&self, refresh: bool) {
        if themes::mark_store_loading(refresh)
            && self
                .requests
                .send(Request::PluginFetchBytes {
                    key: STORE_FETCH_KEY.to_owned(),
                    url: themes::BETTERDISCORD_STORE_URL.to_owned(),
                })
                .is_err()
        {
            themes::apply_store_catalog_response(None, Some("Offline"));
        }
    }

    fn store_details(&self, id: Option<String>, cx: &mut Context<Self>) {
        UI_STATE.with(|s| {
            let mut st = s.borrow_mut();
            st.detail = id;
            st.confirm = None;
        });
        self.themes_top();
        cx.notify();
    }

    fn store_art(&mut self, entry: &StoreEntry, width: f32, detail: bool) -> gpui::Div {
        let height = if detail && entry.thumbnail.is_some() {
            (width * 0.51).min(308.)
        } else if detail {
            160.
        } else {
            112.
        };
        let mut frame = div()
            .w_full()
            .h(px(height))
            .flex_none()
            .overflow_hidden()
            .rounded_t(px(10.))
            .when(detail, |el| el.rounded_b(px(10.)))
            .bg(solid("--background-base-lowest"));
        // The existing art loader downsizes off the UI thread and shares the
        // image cache. Never instantiate a theme to draw its thumbnail.
        if let Some(url) = entry.thumbnail.as_deref()
            && let Some(art) = self.shop_img_box(url, 360., 192.)
        {
            return frame.child(
                gpui::img(art)
                    .size_full()
                    .rounded_t(px(10.))
                    .when(detail, |el| el.rounded_b(px(10.)))
                    .object_fit(if detail {
                        gpui::ObjectFit::Contain
                    } else {
                        gpui::ObjectFit::Cover
                    }),
            );
        }
        if entry.curated {
            return frame.child(preview::sample(&entry.id, detail));
        }
        frame = frame.flex().items_center().justify_center();
        frame.child(subtle("No preview").text_size(px(13.)))
    }

    fn store_install(
        &mut self,
        entry: &StoreEntry,
        installed: bool,
        detail: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let slug = entry.id.clone();
        let busy = UI_STATE.with(|s| s.borrow().installing_ids.contains(&slug));
        if busy {
            return subtle("Installing…")
                .flex_none()
                .text_size(px(13.))
                .into_any_element();
        }
        if installed && !detail {
            return control(format!("theme-store-installed-{slug}"))
                .h(px(32.))
                .child(icon("circle_check", 16., "--text-feedback-positive"))
                .child("Installed")
                .text_size(px(13.))
                .text_color(color("--text-subtle"))
                .on_click(
                    cx.listener(move |this, _, _, cx| this.store_details(Some(slug.clone()), cx)),
                )
                .into_any_element();
        }
        if installed && !UI_STATE.with(|s| s.borrow().confirm.as_ref() == Some(&slug)) {
            return action("themes-reinstall", "Reinstall", None, false)
                .on_click(cx.listener(move |_, _, _, cx| {
                    confirm(Some(slug.clone()));
                    cx.notify();
                }))
                .into_any_element();
        }
        let url = entry.download_url.clone();
        let label = if installed { "Replace file" } else { "Install" };
        let button = action(
            format!("theme-store-install-{slug}"),
            label,
            Some("plugin_download"),
            detail && !installed,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            let start = UI_STATE.with(|s| s.borrow_mut().installing_ids.insert(slug.clone()));
            if !start {
                return;
            }
            confirm(None);
            let prefix = if installed {
                STORE_REPLACE_PREFIX
            } else {
                STORE_INSTALL_PREFIX
            };
            if this
                .requests
                .send(Request::PluginFetchBytes {
                    key: format!("{prefix}{slug}"),
                    url: url.clone(),
                })
                .is_err()
            {
                UI_STATE.with(|s| s.borrow_mut().installing_ids.remove(&slug));
                this.put_app_toast("Unable to download theme.".to_owned(), false, cx);
            }
            cx.notify();
        }));
        if installed {
            return row()
                .flex_wrap()
                .child(cancel(cx))
                .child(button)
                .into_any_element();
        }
        button.into_any_element()
    }

    fn store_card(
        &mut self,
        entry: &StoreEntry,
        installed: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let slug = entry.id.clone();
        let thumb = crate::ui::keyboard::inset_ring_when_focused(
            div().id(SharedString::from(format!("theme-details-{slug}"))),
        )
        .focusable()
        .tab_index(0)
        .w_full()
        .cursor_pointer()
        .overflow_hidden()
        .child(self.store_art(entry, width, false))
        .on_click(cx.listener(move |this, _, _, cx| this.store_details(Some(slug.clone()), cx)));
        let id = entry.id.clone();
        let text = crate::ui::keyboard::inset_ring_when_focused(
            div().id(SharedString::from(format!("theme-caption-{id}"))),
        )
        .cursor_pointer()
        .min_w(px(0.))
        .flex_1()
        .child(title(entry.name.clone()).text_size(px(15.)).truncate())
        .child(subtle(entry.author.clone()).text_size(px(13.)).truncate())
        .on_click(cx.listener(move |this, _, _, cx| this.store_details(Some(id.clone()), cx)));
        let install = self.store_install(entry, installed, false, cx);
        column()
            .gap(px(0.))
            .flex_1()
            .rounded(px(11.))
            .overflow_hidden()
            .border_1()
            .border_color(color("--border-subtle"))
            .bg(solid("--background-surface-high"))
            .child(thumb)
            .child(row().p(px(12.)).child(text).child(install))
    }
    fn theme_details_page(
        &mut self,
        entry: &StoreEntry,
        installed: bool,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let back = quiet("theme-store-back", "‹  All themes")
            .on_click(cx.listener(|this, _, _, cx| this.store_details(None, cx)));
        let source = if entry.curated {
            "Built-in catalog"
        } else {
            "BetterDiscord"
        };
        let mut byline = format!("by {}  ·  {source}", entry.author);
        if !entry.version.is_empty() {
            byline.push_str(&format!("  ·  v{}", entry.version));
        }
        if entry.downloads > 0 {
            byline.push_str(&format!("  ·  {} downloads", entry.downloads));
        }
        let info = column()
            .gap(px(2.))
            .child(title(entry.name.clone()).text_size(px(18.)))
            .child(subtle(byline));
        let installing = self.store_install(entry, installed, true, cx);
        let mut detail = column()
            .gap(px(14.))
            .child(row().child(back))
            .child(
                div()
                    .rounded(px(12.))
                    .overflow_hidden()
                    .child(self.store_art(entry, width, true)),
            )
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .child(info)
                    .child(installing),
            );
        if installed && UI_STATE.with(|s| s.borrow().confirm.as_ref() == Some(&entry.id)) {
            detail = detail.child(
                subtle(format!(
                    "Replace {}? Local edits to that file will be lost.",
                    themes::theme_filename(&entry.id)
                ))
                .text_color(color("--text-feedback-warning")),
            );
        }
        if !entry.description.is_empty() {
            detail =
                detail.child(subtle(entry.description.clone()).text_color(color("--text-default")));
        }
        let mut notes = column()
            .gap(px(4.))
            .pt(px(12.))
            .border_t_1()
            .border_color(color("--border-subtle"));
        if entry.curated && entry.thumbnail.is_none() {
            notes = notes.child(subtle("The preview shows a sample of this theme’s colors."));
        } else if entry.thumbnail.is_some() {
            notes = notes.child(subtle(
                "Preview from BetterDiscord. Some browser styles may look different here.",
            ));
        }
        if let Ok(source_url) = url::Url::parse(&entry.download_url)
            && let Some(host) = source_url.host_str()
        {
            notes = notes.child(subtle(format!("Source   {host}")).text_size(px(13.)));
        }
        if !entry.tags.is_empty() {
            notes = notes.child(subtle(entry.tags.join("  ·  ")).text_size(px(13.)));
        }
        detail.child(notes).into_any_element()
    }

    pub(super) fn themes_store_tab(&mut self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let (catalog, loading, error) = themes::store_snapshot();
        let (filter, requested, detail) = UI_STATE.with(|s| {
            let st = s.borrow();
            (st.store_filter, st.store_page, st.detail.clone())
        });
        let installed: HashSet<_> = themes::local_themes_snapshot()
            .into_iter()
            .map(|entry| entry.filename.to_ascii_lowercase())
            .collect();
        let has = |entry: &StoreEntry| installed.contains(&themes::theme_filename(&entry.id));
        if let Some(id) = detail
            && let Some(entry) = catalog.iter().find(|item| item.id == id)
        {
            return self.theme_details_page(entry, has(entry), width, cx);
        }
        let editor = store_search(cx);
        let query = editor.read(cx).text().trim().to_lowercase();
        let results = catalog
            .iter()
            .filter(|item| filter.matches(item, &query))
            .collect::<Vec<_>>();
        let count = results.len();
        let pages = count.div_ceil(PER_PAGE).max(1);
        let page = requested.min(pages - 1);
        let columns = if width >= 560. { 2 } else { 1 };
        let card_width = if columns == 2 {
            (width - 14.) / 2.
        } else {
            width
        };
        let clear = editor.clone();
        let narrow = width < 430.;
        let search = field()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_w(px(0.))
            .flex_1()
            .h(px(38.))
            .px(px(11.))
            .child(icon("search", 17., "--text-subtle"))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .child(editor.clone()),
            )
            .when(!query.is_empty(), |el| {
                el.child(
                    control("theme-search-clear")
                        .size(px(22.))
                        .child(icon("close", 15., "--text-subtle"))
                        .on_click(cx.listener(move |_, _, _, cx| clear_search(cx, &clear))),
                )
            });
        let mut bar = row().gap(px(10.)).child(search);
        if loading {
            bar = bar.child(subtle("Loading…").flex_none().text_size(px(13.)));
        } else {
            let reload = control("themes-store-refresh")
                .rounded(px(8.))
                .h(px(36.))
                .px(px(8.))
                .hover(|s| s.bg(color("--background-mod-subtle")))
                .child(icon("mod_refresh", 17., "--text-subtle"))
                .when(!narrow || error.is_some(), |el| {
                    el.child(if error.is_some() { "Retry" } else { "Refresh" })
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.request_catalog(true);
                    cx.notify();
                }));
            bar = bar.child(reload);
        }
        let filters = row()
            .flex_wrap()
            .gap(px(3.))
            .children(Filter::ALL.into_iter().map(|choice| {
                segment(
                    format!("themes-filter-{}", choice.label()),
                    choice.label(),
                    choice == filter,
                )
                .when(narrow, |el| el.px(px(6.)).text_size(px(13.)))
                .on_click(cx.listener(move |_, _, _, cx| {
                    UI_STATE.with(|s| {
                        let mut st = s.borrow_mut();
                        st.store_filter = choice;
                        st.store_page = 0;
                    });
                    cx.notify();
                }))
            }));
        let mut panel = column().gap(px(12.)).child(bar);
        if error.is_some() {
            let note = if catalog.iter().all(|entry| entry.curated) {
                "Can’t reach BetterDiscord. You can still browse the built-in catalog."
            } else {
                "Can’t refresh BetterDiscord. Showing the last catalog."
            };
            panel = panel.child(subtle(note).text_size(px(13.)));
        }
        let summary = if count == 1 {
            "1 theme".to_owned()
        } else {
            format!("{count} themes")
        };
        let options = row().justify_between().flex_wrap().child(filters).child(
            row()
                .gap(px(10.))
                .child(subtle(summary).text_size(px(13.)))
                .when(pages > 1, |r| {
                    r.child(pager("themes-above", page, pages, cx))
                }),
        );
        panel = panel.child(options);
        if results.is_empty() {
            return panel
                .child(
                    column()
                        .items_center()
                        .py(px(32.))
                        .gap(px(8.))
                        .child(title("No themes found"))
                        .child(
                            quiet("themes-reset-search", "Clear search and filters")
                                .text_color(color("--text-link"))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    UI_STATE.with(|s| s.borrow_mut().store_filter = Filter::All);
                                    clear_search(cx, &editor);
                                })),
                        ),
                )
                .into_any_element();
        }
        let visible = &results[page * PER_PAGE..((page + 1) * PER_PAGE).min(count)];
        for pair in visible.chunks(columns) {
            let mut cards = row().items_start().gap(px(14.)).w_full();
            for entry in pair {
                cards = cards.child(self.store_card(entry, has(entry), card_width, cx));
            }
            if pair.len() < columns {
                cards = cards.child(div().flex_1());
            }
            panel = panel.child(cards);
        }
        if pages > 1 {
            panel = panel.child(pager("themes-below", page, pages, cx));
        }
        panel.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_can_search_past_the_first_page_and_combine_tags_and_author() {
        let catalog = themes::curated_store_entries();
        let find = |filter: Filter, terms: &str| {
            catalog
                .iter()
                .filter(|entry| filter.matches(entry, terms))
                .count()
        };
        assert!(catalog.len() > PER_PAGE);
        assert_eq!(find(Filter::All, ""), catalog.len());
        assert_eq!(find(Filter::Light, "catppuccin"), 1);
        assert_eq!(find(Filter::Dark, "latte"), 0);
        assert!(find(Filter::All, "refact0r") > 2);
        assert!(find(Filter::Dark, "pastel") > 0);
        assert_eq!(find(Filter::All, "no-such-theme"), 0);
    }
}
