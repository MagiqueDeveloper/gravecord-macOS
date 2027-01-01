//! A local theme's settings, unfolded under its card by its cog: the `@property` settings BetterDiscord's theme
//! settings panel shows (`ui/settings/themesettings.tsx` and `modules/themes/panel.ts` on its development branch), or,
//! for a theme without them, the variables it documents for editing by hand. A value is stored for the theme and
//! applied after it (`themes::set_theme_value`), so it stays when the theme's file updates.
use super::*;
use crate::parity::Parity as _;
use dc_themes::settings::{self as ts, SettingControl, ThemeSetting, ThemeVariable};
use std::cell::Cell;
use std::rc::Rc;

/// How a text box's text becomes the stored value.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Typed {
    /// As typed; an emptied box puts the theme's value back.
    Plain,
    /// A `<string>` setting's text, quoted.
    Quoted,
    /// A `<url>` setting's link, in `url()`; an empty link is the blank picture.
    Link,
}

impl Typed {
    fn show(self, value: &str) -> String {
        match self {
            Self::Plain => value.to_owned(),
            Self::Quoted => ts::read_css_string(value),
            Self::Link => ts::read_css_url(value),
        }
    }

    fn write(self, text: &str) -> Option<String> {
        match self {
            Self::Plain => Some(text.trim().to_owned()).filter(|value| !value.is_empty()),
            Self::Quoted => Some(ts::quote_css_string(text)),
            Self::Link => Some(ts::write_css_url(text)),
        }
    }
}

fn name_label(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(16.))
        .line_height(px(20.))
        .font_weight(FontWeight(500.))
        .text_color(color("--text-strong"))
        .child(text.into())
}

fn note(text: impl Into<SharedString>) -> gpui::Div {
    div().text_size(px(14.)).line_height(px(18.)).text_color(color("--text-subtle")).child(text.into())
}

fn warning(text: impl Into<SharedString>) -> gpui::Div {
    div().text_size(px(12.)).line_height(px(16.)).text_color(color("--text-feedback-warning")).child(text.into())
}

fn overridden(places: &[String]) -> Option<gpui::Div> {
    (!places.is_empty()).then(|| {
        let shown = places.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
        let more = places.len().saturating_sub(3);
        warning(if more > 0 {
            dc_intl::msg!("themes.overridden-more", places = shown, more = more)
        } else {
            dc_intl::msg!("themes.overridden", places = shown)
        })
    })
}

/// Stores a value picked with a click, and drops the property's text box so it comes back showing the new value. A
/// value that can't be stored is named under the box.
fn picked(file: &str, property: &str, value: Option<&str>) {
    let stored = themes::set_theme_value(file, property, value);
    UI_STATE.with(|s| s.borrow_mut().custom_fields.remove(property));
    note_refused(property, !stored);
}

fn note_refused(property: &str, refused: bool) {
    UI_STATE.with(|s| {
        let mut st = s.borrow_mut();
        if refused {
            st.refused.insert(property.to_owned());
        } else {
            st.refused.remove(property);
        }
    });
}

/// Names under the box whether the text typed for `property` fits, and with `store` stores it when it does. Typing
/// only checks: each stored value compiles the theme again, so a value is stored on Enter and when the box loses
/// the focus.
fn note_typed(file: &str, property: &str, typed: Typed, check: Option<&ThemeSetting>, text: &str, store: bool) {
    let value = typed.write(text);
    let mut fits = match (&value, check) {
        (None, _) => true,
        (Some(value), Some(setting)) => ts::accepts(setting, value),
        (Some(value), None) => ts::is_safe_value(value),
    };
    if fits && store {
        fits = themes::set_theme_value(file, property, value.as_deref());
    }
    note_refused(property, !fits);
}

/// An open text box under a theme's settings: its editor, what its text is stored as, whether it was typed in since
/// it was last stored, and the focus listener that stores it when the box loses the focus.
pub(super) struct CustomField {
    editor: Entity<Editor>,
    file: String,
    property: String,
    typed: Typed,
    check: Option<ThemeSetting>,
    unstored: Rc<Cell<bool>>,
    _blur: gpui::Subscription,
}

impl CustomField {
    /// Stores what was typed in the box, as leaving it does.
    pub(super) fn store(&self, cx: &gpui::App) {
        if self.unstored.replace(false) {
            let text = self.editor.read(cx).text();
            note_typed(&self.file, &self.property, self.typed, self.check.as_ref(), text, true);
        }
    }
}

/// The colour a value names, for its swatch.
fn swatch_color(value: &str) -> Option<gpui::Rgba> {
    dc_themes::color::parse_color(value).map(gpui::rgba)
}

fn swatch(fill: Option<gpui::Rgba>, size: f32) -> gpui::Div {
    div()
        .flex_none()
        .size(px(size))
        .rounded(px(6.))
        .border_1()
        .border_color(color("--border-subtle"))
        .when_some(fill, |swatch, fill| swatch.bg(fill))
}

impl Root {
    /// The panel under a local theme's card.
    pub(super) fn themes_custom_panel(&mut self, file: &str, enabled: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some((custom, saved)) = themes::theme_customisation(file) else {
            return note(dc_intl::tr("The theme's file can't be read.")).into_any_element();
        };
        let reset_key = format!("theme-values:{file}");
        let confirming = UI_STATE.with(|s| s.borrow().confirm.as_deref() == Some(reset_key.as_str()));
        let intro = match (enabled, custom.settings.is_empty()) {
            (false, _) => dc_intl::tr("The theme is off. Values set here apply once it's on, and stay when the theme updates."),
            (true, true) => {
                dc_intl::tr("Variables this theme sets for you to change. A change applies right away and stays when the theme \
                 updates.")
            }
            (true, false) => dc_intl::tr("A change applies right away and stays when the theme updates."),
        };
        let mut top = row().justify_between().flex_wrap().child(note(intro).flex_1());
        if !saved.is_empty() {
            let owned = file.to_owned();
            top = top.child(if confirming {
                row()
                    .child(cancel(cx))
                    .child(
                        quiet("theme-values-reset-confirm", dc_intl::tr("Reset all"))
                            .text_color(color("--text-feedback-critical"))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                confirm(None);
                                themes::reset_theme_values(&owned);
                                UI_STATE.with(|s| {
                                    let mut st = s.borrow_mut();
                                    st.custom_fields.clear();
                                    st.refused.clear();
                                    st.custom_waiting.clear();
                                });
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            } else {
                quiet(format!("theme-values-reset-{file}"), dc_intl::tr("Reset all"))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        confirm(Some(reset_key.clone()));
                        cx.notify();
                    }))
                    .into_any_element()
            });
        }
        let mut panel = column().gap(px(18.)).pt(px(4.)).debug_selector(|| "theme-settings-panel".into()).child(top);
        if custom.settings.is_empty() {
            for variable in &custom.variables {
                let row = self.custom_variable_row(file, variable, saved.get(&variable.property), cx);
                panel = panel.child(row);
            }
        } else {
            let ungrouped = custom.settings.iter().filter(|s| s.group.is_none());
            for setting in ungrouped {
                let row = self.custom_setting_row(file, setting, saved.get(&setting.property), cx);
                panel = panel.child(row);
            }
            let mut groups: Vec<&str> = Vec::new();
            for group in custom.settings.iter().filter_map(|s| s.group.as_deref()) {
                if !groups.contains(&group) {
                    groups.push(group);
                }
            }
            for group in groups {
                let mut section = column().gap(px(18.)).pt(px(6.)).border_t_1().border_color(color("--border-subtle"));
                section = section.child(title(group.to_owned()));
                for setting in custom.settings.iter().filter(|s| s.group.as_deref() == Some(group)) {
                    let row = self.custom_setting_row(file, setting, saved.get(&setting.property), cx);
                    section = section.child(row);
                }
                panel = panel.child(section);
            }
        }
        // The rules that became no setting, for the theme's author.
        let skipped: Vec<String> = custom
            .warnings
            .iter()
            .filter(|w| !custom.settings.iter().any(|s| s.property == w.property))
            .map(|w| dc_intl::msg!("themes.on-line", property = w.property, line = w.line, message = w.message))
            .collect();
        if !skipped.is_empty() {
            panel = panel.child(
                column()
                    .gap(px(2.))
                    .child(note(dc_intl::tr("Not shown as settings:")).text_size(px(12.)))
                    .children(skipped.into_iter().map(|line| note(line).text_size(px(12.)).line_height(px(16.)))),
            );
        }
        panel.into_any_element()
    }

    fn custom_reset(&self, file: &str, property: &str, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let (owned, prop) = (file.to_owned(), property.to_owned());
        control(format!("theme-value-reset-{file}-{property}"))
            .size(px(28.))
            .rounded(px(6.))
            .hover(|s| s.bg(color("--background-mod-subtle")))
            .child(icon("undo", 16., "--interactive-text-default"))
            .on_click(cx.listener(move |_, _, _, cx| {
                picked(&owned, &prop, None);
                UI_STATE.with(|s| s.borrow_mut().custom_waiting.remove(&prop));
                cx.notify();
            }))
    }

    fn custom_variable_row(
        &mut self,
        file: &str,
        variable: &ThemeVariable,
        saved: Option<&String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let value = saved.cloned().unwrap_or_else(|| variable.value.clone());
        let fill = swatch_color(&value);
        let text = self.custom_text_box(file, &variable.property, &value, Typed::Plain, None, cx);
        let head = row()
            .gap(px(12.))
            .child(name_label(variable.property.clone()).font_family(MONO).text_size(px(14.)).flex_1().truncate())
            .children(saved.map(|_| self.custom_reset(file, &variable.property, cx)));
        column()
            .gap(px(6.))
            .child(head)
            .children(variable.note.clone().map(note))
            .child(row().gap(px(8.)).children(fill.map(|fill| swatch(Some(fill), 28.))).child(text))
            .children(self.custom_refused(&variable.property))
            .children(overridden(&variable.overridden_at))
            .into_any_element()
    }

    fn custom_refused(&self, property: &str) -> Option<gpui::Div> {
        UI_STATE
            .with(|s| s.borrow().refused.contains(property))
            .then(|| warning(dc_intl::tr("That value doesn't fit here, so the last one that did stays.")))
    }

    fn custom_setting_row(
        &mut self,
        file: &str,
        setting: &ThemeSetting,
        saved: Option<&String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let value = saved.cloned().unwrap_or_else(|| setting.default_value().to_owned());
        let control = ts::pick_control(setting);
        let head = column()
            .gap(px(2.))
            .flex_1()
            .min_w(px(0.))
            .child(name_label(setting.name.clone()))
            .children(setting.note.clone().map(note));
        let reset = saved.map(|_| self.custom_reset(file, &setting.property, cx));
        let element = self.custom_control(file, setting, &control, &value, cx);
        let item = if matches!(control, SettingControl::Switch) {
            column().child(row().gap(px(12.)).child(head).children(reset).child(element))
        } else {
            column().gap(px(8.)).child(row().gap(px(12.)).child(head).children(reset)).child(element)
        };
        item.children(self.custom_refused(&setting.property))
            .children(overridden(&setting.overridden_at))
            .into_any_element()
    }

    fn custom_control(
        &mut self,
        file: &str,
        setting: &ThemeSetting,
        control: &SettingControl,
        value: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let property = setting.property.as_str();
        match control {
            SettingControl::Switch => {
                let (owned, prop) = (file.to_owned(), property.to_owned());
                render::plugin_switch(
                    format!("theme-value-switch-{file}-{property}").into(),
                    value == "true",
                    move |_, on| picked(&owned, &prop, Some(if on { "true" } else { "false" })),
                    cx,
                )
                .into_any_element()
            }
            SettingControl::Choice { options, .. } => {
                self.custom_choices(file, property, options, Some(value), None, cx).into_any_element()
            }
            SettingControl::Slider { min, max, step, units } => {
                let caption = dc_intl::msg!(
                    "themes.range",
                    least = ts::write_number(*min, units.first().map_or("", String::as_str)),
                    most = ts::write_number(*max, units.first().map_or("", String::as_str))
                );
                column()
                    .gap(px(4.))
                    .child(self.custom_number(file, setting, value, (Some(*min), Some(*max), *step), units, cx))
                    .child(note(caption).text_size(px(12.)))
                    .into_any_element()
            }
            SettingControl::Number { min, max, step, units } => {
                self.custom_number(file, setting, value, (*min, *max, *step), units, cx).into_any_element()
            }
            SettingControl::Color { palette } => {
                let mut swatches = row().gap(px(6.)).flex_wrap();
                for (index, entry) in palette.iter().enumerate() {
                    let fill = swatch_color(entry);
                    let (owned, prop, entry) = (file.to_owned(), property.to_owned(), entry.clone());
                    swatches = swatches.child(
                        swatch(fill, 24.)
                            .id(SharedString::from(format!("theme-value-swatch-{file}-{property}-{index}")))
                            .cursor_pointer()
                            .on_click(cx.listener(move |_, _, _, cx| {
                                picked(&owned, &prop, Some(&entry));
                                cx.notify();
                            })),
                    );
                }
                let shown = swatch(swatch_color(value), 28.)
                    .debug_selector({
                        let id = format!("theme-value-colour-{property}");
                        move || id
                    })
                    .parity_with_border("theme-value-colour", 1.);
                let text = self.custom_text_box(file, property, value, Typed::Plain, Some(setting), cx);
                column()
                    .gap(px(8.))
                    .child(row().gap(px(8.)).child(shown).child(text))
                    .when(!palette.is_empty(), |c| c.child(swatches))
                    .into_any_element()
            }
            SettingControl::Text => self.custom_text_box(file, property, value, Typed::Quoted, Some(setting), cx),
            SettingControl::Url => self.custom_text_box(file, property, value, Typed::Link, Some(setting), cx),
            SettingControl::Custom { options, control: inner, starter, .. } => {
                let is_keyword = options.iter().any(|(keyword, _)| keyword == value);
                let waiting = UI_STATE.with(|s| s.borrow().custom_waiting.contains(property));
                let is_custom = !is_keyword || waiting;
                let starter = starter.clone();
                let choices = self.custom_choices(
                    file,
                    property,
                    options,
                    (!is_custom).then_some(value),
                    Some((is_custom, starter.clone())),
                    cx,
                );
                let mut out = column().gap(px(8.)).child(choices);
                if is_custom {
                    let typed_value = if is_keyword { starter.unwrap_or_default() } else { value.to_owned() };
                    out = out.child(self.custom_control(file, setting, inner, &typed_value, cx));
                }
                out.into_any_element()
            }
        }
    }

    /// Keyword choices as a radio list, as plugin settings show theirs. With `custom` the list ends with Custom:
    /// whether it is picked, and the value picking it applies (none waits for typing).
    fn custom_choices(
        &mut self,
        file: &str,
        property: &str,
        options: &[(String, String)],
        selected: Option<&str>,
        custom: Option<(bool, Option<String>)>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let option = |index: usize, label: String, chosen: bool| {
            div()
                .id(SharedString::from(format!("theme-value-option-{file}-{property}-{index}")))
                .flex()
                .items_center()
                .gap(px(8.))
                .p(px(8.))
                .rounded(px(8.))
                .cursor_pointer()
                .when(chosen, |this| this.bg(color("--background-mod-normal")))
                .hover(|style| style.bg(color("--background-mod-muted")))
                .child(render::radio_dot(chosen))
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(16.))
                        .line_height(px(20.))
                        .text_color(color("--text-default"))
                        .child(label),
                )
        };
        let mut list = div().flex().flex_col().gap(px(4.));
        for (index, (keyword, label)) in options.iter().enumerate() {
            let (owned, prop, keyword) = (file.to_owned(), property.to_owned(), keyword.clone());
            let chosen = selected == Some(keyword.as_str());
            list = list.child(option(index, label.clone(), chosen).on_click(cx.listener(move |_, _, _, cx| {
                picked(&owned, &prop, Some(&keyword));
                UI_STATE.with(|s| s.borrow_mut().custom_waiting.remove(&prop));
                cx.notify();
            })));
        }
        if let Some((chosen, starter)) = custom {
            let (owned, prop) = (file.to_owned(), property.to_owned());
            list = list.child(option(options.len(), dc_intl::t("2ArXy1").to_owned(), chosen).on_click(cx.listener(
                move |_, _, _, cx| {
                    if chosen {
                        return;
                    }
                    match &starter {
                        Some(starter) => picked(&owned, &prop, Some(starter)),
                        None => UI_STATE.with(|s| {
                            s.borrow_mut().custom_waiting.insert(prop.clone());
                        }),
                    }
                    cx.notify();
                },
            )));
        }
        list
    }

    /// A number with steppers, its text box and, when it takes more than one unit, the units to switch between.
    fn custom_number(
        &mut self,
        file: &str,
        setting: &ThemeSetting,
        value: &str,
        (min, max, step): (Option<f64>, Option<f64>, f64),
        units: &[String],
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let property = setting.property.as_str();
        let parsed = ts::read_number(value, units);
        let stepper = |sign: f64, glyph: &'static str, cx: &mut Context<Self>| {
            let id = SharedString::from(format!(
                "theme-value-step-{file}-{property}-{}",
                if sign < 0. { "down" } else { "up" }
            ));
            let base = div()
                .id(id)
                .size(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .border_1()
                .border_color(color("--control-secondary-border-default"))
                .bg(color("--control-secondary-background-default"))
                .text_color(color("--control-secondary-text-default"))
                .text_size(px(16.))
                .child(glyph);
            match &parsed {
                Some((number, unit)) => {
                    let next = (number + sign * step).max(min.unwrap_or(f64::MIN)).min(max.unwrap_or(f64::MAX));
                    let next = ts::write_number(next, unit);
                    let (owned, prop) = (file.to_owned(), property.to_owned());
                    base.cursor_pointer()
                        .hover(|style| style.bg(color("--control-secondary-background-hover")))
                        .on_click(cx.listener(move |_, _, _, cx| {
                            picked(&owned, &prop, Some(&next));
                            cx.notify();
                        }))
                }
                None => base.opacity(0.5),
            }
        };
        let down = stepper(-1., "\u{2212}", cx);
        let up = stepper(1., "+", cx);
        let text = self.custom_text_box(file, property, value, Typed::Plain, Some(setting), cx);
        let mut out = row().gap(px(8.)).child(down).child(text).child(up);
        if units.len() > 1
            && let Some((number, current)) = parsed
        {
            for unit in units {
                let chosen = *unit == current;
                let next = ts::write_number(number, unit);
                let (owned, prop) = (file.to_owned(), property.to_owned());
                out = out.child(
                    control(format!("theme-value-unit-{file}-{property}-{unit}"))
                        .h(px(30.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .when(chosen, |item| {
                            item.bg(color("--background-mod-strong")).text_color(color("--text-strong"))
                        })
                        .when(!chosen, |item| {
                            item.text_color(color("--text-subtle")).hover(|s| s.bg(color("--background-mod-subtle")))
                        })
                        .child(unit.clone())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            picked(&owned, &prop, Some(&next));
                            cx.notify();
                        })),
                );
            }
        }
        out
    }

    /// A value's text box. It shows the value until clicked and only then becomes an editor, so a theme with many
    /// variables keeps one editor open, not one per row. Enter or leaving the box stores a typed value that fits; one
    /// that doesn't is kept in the box and named under it as it is typed. A box only clicked into stores nothing, so
    /// the theme's own value isn't pinned.
    fn custom_text_box(
        &mut self,
        file: &str,
        property: &str,
        value: &str,
        typed: Typed,
        setting: Option<&ThemeSetting>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let boxed = field().flex_1().min_w(px(0.)).min_h(px(36.)).px(px(10.)).py(px(7.)).font_family(MONO);
        if let Some(editor) = UI_STATE.with(|s| s.borrow().custom_fields.get(property).map(|f| f.editor.clone())) {
            return boxed.child(editor).into_any_element();
        }
        let shown = typed.show(value);
        let (owned, prop, check) = (file.to_owned(), property.to_owned(), setting.cloned());
        boxed
            .id(SharedString::from(format!("theme-value-text-{file}-{property}")))
            .debug_selector({
                let id = format!("theme-value-text-{property}");
                move || id
            })
            .cursor_text()
            .child(
                div()
                    .truncate()
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .text_color(color("--text-default"))
                    .child(shown.clone()),
            )
            .on_click(cx.listener(move |_, _, window, cx| {
                let editor = cx.new(|cx| {
                    let mut editor = Editor::new(super::super::search::field_style(), cx);
                    editor.set_spellcheck(false);
                    // Enter stores the value and leaves the text for more editing.
                    editor.set_keeps_text(true);
                    editor.set_text(&shown);
                    editor
                });
                let unstored = Rc::new(Cell::new(false));
                let (file, property, setting, edited) = (owned.clone(), prop.clone(), check.clone(), unstored.clone());
                cx.subscribe(&editor, move |_, entity, event: &EditorEvent, cx| {
                    let store = match event {
                        EditorEvent::Edited => {
                            edited.set(true);
                            false
                        }
                        EditorEvent::Submit(_) if edited.replace(false) => true,
                        EditorEvent::Submit(_) | EditorEvent::Cancel => return,
                    };
                    note_typed(&file, &property, typed, setting.as_ref(), entity.read(cx).text(), store);
                    cx.notify();
                })
                .detach();
                let focus = gpui::Focusable::focus_handle(editor.read(cx), cx);
                let blur = {
                    let (file, property, setting, edited) =
                        (owned.clone(), prop.clone(), check.clone(), unstored.clone());
                    let weak = editor.downgrade();
                    cx.on_blur(&focus, window, move |_, _, cx| {
                        if edited.replace(false)
                            && let Some(editor) = weak.upgrade()
                        {
                            note_typed(&file, &property, typed, setting.as_ref(), editor.read(cx).text(), true);
                            cx.notify();
                        }
                    })
                };
                let field = CustomField {
                    editor,
                    file: owned.clone(),
                    property: prop.clone(),
                    typed,
                    check: check.clone(),
                    unstored,
                    _blur: blur,
                };
                UI_STATE.with(|s| s.borrow_mut().custom_fields.insert(prop.clone(), field));
                window.focus(&focus, cx);
                cx.notify();
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picked value the theme's stylesheet can't take is named under its box, as a typed one is.
    #[test]
    fn a_refused_pick_is_named_under_its_box() {
        let _guard = themes::TestQuickCssGuard::install("");
        let property = "--refused-pick";
        UI_STATE.with(|s| s.borrow_mut().refused.remove(property));
        picked("refused-pick.theme.css", property, Some("red; color: blue"));
        assert!(UI_STATE.with(|s| s.borrow().refused.contains(property)));
        UI_STATE.with(|s| s.borrow_mut().refused.remove(property));
    }
}
