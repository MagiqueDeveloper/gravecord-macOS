//! Application widgets on the Board: the app's widget configuration (`GET /applications/<id>/widget-configs`, module
//! 382483 `un`, kept by `ApplicationWidgetConfigStore` of module 385113, the first config of an app being its config)
//! laid out by module 886100 (`kH`) over the person's application identity (`GET /users/<id>/application-identities
//! ?with_profiles=true`, module 201718, the data of its profile read by `VG` of module 90947).
//!
//! The widget card (`widgetContainer_zEJODa`: no padding, the card's menu in a header 12px down and 16px in) carries
//! the `widget_top` surface (`widget_top_hero` or `widget_top_contained`: the app's icon and name, a title and up to
//! three subtitles, the hero picture on the right or the contained picture in a box) over the `widget_bottom` surface
//! (`widget_bottom_stats`: six stats in three columns; `widget_bottom_progress`: an objective with a bar;
//! `widget_bottom_collection`: four items in two columns) under a 1px `--border-subtle` line.

use super::Root;
use super::dm_profile::Palette;
use dc_state::Id;
use gpui::{
    AnyElement, Context, FontWeight, Hsla, IntoElement, Rgba, SharedString, div, img,
    linear_color_stop, linear_gradient, prelude::*, px, relative,
};
use serde_json::Value;
use std::collections::HashMap;

pub(super) const CONFIG_PREFIX: &str = "app-widget-config:";
pub(super) const IDENTITY_PREFIX: &str = "app-identities:";

/// A value a field resolves to (`STRING`, `NUMBER`, `MEDIA` of module 398251).
#[derive(Clone, Debug, PartialEq)]
pub(super) enum FieldValue {
    Text(String),
    Number(f64),
    Media {
        url: String,
        width: f64,
        height: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Text,
    Number,
    Media,
}

impl FieldValue {
    fn kind(&self) -> Kind {
        match self {
            Self::Text(_) => Kind::Text,
            Self::Number(_) => Kind::Number,
            Self::Media { .. } => Kind::Media,
        }
    }
}

/// A resolved field and its `presentation_type` (`text`, `number`, `image`, `duration`).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Resolved {
    pub value: FieldValue,
    pub presentation: String,
}

fn media(value: &Value) -> Option<FieldValue> {
    let (width, height) = (value["width"].as_f64()?, value["height"].as_f64()?);
    (width > 0. && height > 0.).then(|| FieldValue::Media {
        url: value["proxy_url"].as_str().unwrap_or_default().to_owned(),
        width,
        height,
    })
}

/// `VG` of module 90947: an identity profile's data by name: `username`, the `data.primary` values (strings, numbers
/// and pictures with a size) and the `data.dynamic` entries (type 1 string, 2 number, 3 picture).
pub(super) fn identity_data(profile: &Value) -> HashMap<String, FieldValue> {
    let mut data = HashMap::new();
    if let Some(name) = profile["username"].as_str() {
        data.insert("username".to_owned(), FieldValue::Text(name.to_owned()));
    }
    for (key, value) in profile["data"]["primary"].as_object().into_iter().flatten() {
        let entry = match value {
            Value::String(text) => Some(FieldValue::Text(text.clone())),
            Value::Number(number) => number.as_f64().map(FieldValue::Number),
            Value::Object(object)
                if ["url", "proxy_url", "loading_state"]
                    .iter()
                    .all(|key| object.contains_key(*key)) =>
            {
                media(value)
            }
            _ => None,
        };
        if let Some(entry) = entry {
            data.insert(key.clone(), entry);
        }
    }
    for entry in profile["data"]["dynamic"].as_array().into_iter().flatten() {
        let Some(name) = entry["name"].as_str() else {
            continue;
        };
        let value = match entry["type"].as_i64() {
            Some(1) => entry["value"]
                .as_str()
                .map(|text| FieldValue::Text(text.to_owned())),
            Some(2) => entry["value"].as_f64().map(FieldValue::Number),
            Some(3) => media(&entry["value"]),
            _ => None,
        };
        if let Some(value) = value {
            data.insert(name.to_owned(), value);
        }
    }
    data
}

/// The ladder of image sizes of module 776231 (`kr`: the first not smaller than the width, else the largest).
const SIZES: [u32; 31] = [
    16, 20, 22, 24, 28, 32, 40, 44, 48, 56, 60, 64, 80, 96, 100, 128, 160, 240, 256, 300, 320, 480,
    512, 600, 640, 1024, 1280, 1536, 2048, 3072, 4096,
];

/// `Q` of module 549699: an application asset's picture, sized from its width.
pub(super) fn asset_url(app: &str, asset: &Value) -> String {
    let id = asset["asset_id"].as_str().unwrap_or_default();
    let width = asset["metadata"]["width"].as_f64().unwrap_or(0.);
    let size = SIZES
        .iter()
        .copied()
        .find(|size| width <= f64::from(*size))
        .unwrap_or(4096);
    let mut url = format!("https://cdn.discordapp.com/app-assets/{app}/{id}.webp?size={size}");
    if asset["metadata"]["is_animated"] == true {
        url.push_str("&animated=true");
    }
    url
}

/// What fields resolve against: the identity's data and the config's assets.
pub(super) struct Context2<'a> {
    pub app: &'a str,
    pub data: &'a HashMap<String, FieldValue>,
    pub assets: &'a [Value],
}

/// `J` of module 398251: a field of a component as one of the `accepted` kinds, or none.
pub(super) fn resolve(
    field: &Value,
    accepted: &[Kind],
    context: &Context2<'_>,
) -> Option<Resolved> {
    if !field.is_object() {
        return None;
    }
    let presentation = field["presentation_type"].as_str().unwrap_or_default();
    match field["value_type"].as_str() {
        Some("data") => {
            let name = field["value"].as_str().unwrap_or_default();
            let fits = |value: &FieldValue| {
                let allowed: &[Kind] = match presentation {
                    "text" => &[Kind::Text],
                    "number" | "duration" => &[Kind::Number],
                    "image" => &[Kind::Media],
                    _ => &[],
                };
                allowed.contains(&value.kind()) && accepted.contains(&value.kind())
            };
            match context.data.get(name).filter(|value| fits(value)) {
                // `playtime_hours` shown as a duration is given in milliseconds.
                Some(FieldValue::Number(hours))
                    if name == "playtime_hours" && presentation == "duration" =>
                {
                    Some(Resolved {
                        value: FieldValue::Number((60. * hours * 60_000.).floor()),
                        presentation: presentation.to_owned(),
                    })
                }
                Some(value) => Some(Resolved {
                    value: value.clone(),
                    presentation: presentation.to_owned(),
                }),
                None => resolve(&field["fallback"], accepted, context),
            }
        }
        Some("custom_string") => {
            (presentation == "text" && accepted.contains(&Kind::Text)).then(|| Resolved {
                value: FieldValue::Text(field["value"].as_str().unwrap_or_default().to_owned()),
                presentation: "text".to_owned(),
            })
        }
        Some("application_asset") => {
            if !accepted.contains(&Kind::Media) {
                return None;
            }
            let key = field["value"].as_str()?;
            let asset = context
                .assets
                .iter()
                .find(|asset| asset["key"].as_str() == Some(key))?;
            Some(Resolved {
                value: FieldValue::Media {
                    url: asset_url(context.app, asset),
                    width: asset["metadata"]["width"].as_f64().unwrap_or(0.),
                    height: asset["metadata"]["height"].as_f64().unwrap_or(0.),
                },
                presentation: "image".to_owned(),
            })
        }
        _ => None,
    }
}

/// Thousands separators over a run of digits (`1234567` to `1,234,567`).
fn grouped(digits: &str) -> String {
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// `l` of module 108089: `floor(log10(x))` for `x > 0`, stepped until `10^l <= x < 10^(l + 1)`.
fn magnitude(value: f64) -> i32 {
    if value == 0. {
        return 0;
    }
    let mut order = value.log10().floor() as i32;
    while 10f64.powf(f64::from(order)) > value {
        order -= 1;
    }
    while 10f64.powf(f64::from(order + 1)) <= value {
        order += 1;
    }
    order
}

/// `Intl.NumberFormat("en-US", {notation: "compact", compactDisplay: "short"})`: `K`, `M`, `B` and `T` from a
/// thousand, then the more precise of no fraction digits and two significant digits (`0.25`, `1.2K`, `123K`), with
/// thousands separators from five integer digits (`15,000T`).
fn en_compact(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let size = value.abs();
    if size.is_infinite() {
        return format!("{sign}\u{221e}");
    }
    let (scaled, suffix) = if size < 1000. {
        (size, "")
    } else {
        let exponent = (magnitude(size) / 3 * 3).min(12);
        let suffix = match exponent {
            3 => "K",
            6 => "M",
            9 => "B",
            _ => "T",
        };
        (size / 10f64.powf(f64::from(exponent)), suffix)
    };
    let digits = if scaled != 0. && scaled < 10. {
        // Two significant digits, trailing zeros dropped.
        let decimals = usize::try_from(1 - magnitude(scaled)).unwrap_or(0);
        let text = format!("{scaled:.decimals$}");
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            text
        }
    } else {
        let whole = format!("{scaled:.0}");
        if whole.len() < 5 { whole } else { grouped(&whole) }
    };
    format!("{sign}{digits}{suffix}")
}

/// `e` of module 108089 in en-US: the value cut (not rounded) to two significant digits of its compact unit, then
/// written compact (`1.2K`, `88`, `0.25`, `1500T`); zero and non-finite values go to the formatter as they are.
pub(super) fn compact_number(value: f64) -> String {
    if value == 0. || !value.is_finite() {
        return en_compact(value);
    }
    let order = magnitude(value.abs());
    // The unit the compact formatter writes `10^order` in: 1 up to 999, then a thousand, a million, a billion and a
    // trillion, which also carries everything larger.
    let unit = if order < 3 {
        1.
    } else {
        10f64.powf(f64::from((order / 3 * 3).min(12)))
    };
    let scaled = value / unit;
    let digits = (magnitude(scaled.abs()) - 1).clamp(-15, 0);
    let step = 10f64.powf(f64::from(-digits));
    let cut = (scaled * step).floor() / step * unit;
    en_compact(if cut.is_finite() { cut } else { value })
}

/// `Intl.DurationFormat("en-US", {style: "narrow"})` (module 314266 `Y`) over the hours, minutes, seconds and
/// milliseconds of module 886100 `q`: the units that are not zero, `1h 22m 12s`, hours with thousands separators, and
/// an empty string for zero.
pub(super) fn narrow_duration(ms: f64) -> String {
    let total = if ms.is_finite() {
        ms.max(0.).floor() as u64
    } else {
        0
    };
    let hours = total / 3_600_000;
    [
        (hours, format!("{}h", grouped(&hours.to_string()))),
        (total / 60_000 % 60, format!("{}m", total / 60_000 % 60)),
        (total / 1_000 % 60, format!("{}s", total / 1_000 % 60)),
        (total % 1_000, format!("{}ms", total % 1_000)),
    ]
    .into_iter()
    .filter(|(value, _)| *value > 0)
    .map(|(_, text)| text)
    .collect::<Vec<_>>()
    .join(" ")
}

/// What a part of a component shows (the `status` of module 779300): nothing, the skeleton bar of a field that did
/// not resolve, or its value.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Shown<T> {
    Hidden,
    Skeleton,
    Value(T),
}

/// A text line or stat value and the picture of its `icon` field.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct TextValue {
    pub text: String,
    pub icon: Option<FieldValue>,
}

/// A text line of `Z` (`Hx` of module 779300): "label: value", the value a dash when it is empty. A missing component is
/// the skeleton when `required` (the title) and hidden otherwise; a component whose text and label both fail to
/// resolve is the skeleton.
pub(super) fn text_line(
    component: &Value,
    context: &Context2<'_>,
    required: bool,
) -> Shown<TextValue> {
    if !component.is_object() {
        return if required {
            Shown::Skeleton
        } else {
            Shown::Hidden
        };
    }
    let fields = &component["fields"];
    let text = resolve(&fields["text"], &[Kind::Text, Kind::Number], context);
    let label = resolve(&fields["label"], &[Kind::Text, Kind::Number], context);
    if text.is_none() && label.is_none() {
        return Shown::Skeleton;
    }
    let show = |value: &FieldValue| match value {
        FieldValue::Text(text) => text.clone(),
        FieldValue::Number(number) => compact_number(*number),
        FieldValue::Media { .. } => String::new(),
    };
    let prefix = label
        .map(|label| show(&label.value))
        .filter(|label| !label.is_empty())
        .map(|label| format!("{label}: "))
        .unwrap_or_default();
    let value = text
        .map(|text| show(&text.value))
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "\u{2013}".to_owned());
    let icon = resolve(&fields["icon"], &[Kind::Media], context).map(|icon| icon.value);
    Shown::Value(TextValue {
        text: format!("{prefix}{value}"),
        icon,
    })
}

/// A stat of `Y` (`CZ` of module 779300).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Stat {
    /// A string, a duration or a compact number, and the picture of the `icon` field; the 8ch skeleton when it does
    /// not resolve.
    pub value: Shown<TextValue>,
    /// Hidden without a `label` field, the 6ch skeleton when it does not resolve.
    pub label: Shown<String>,
}

/// A stat (`CZ` of module 779300): none for a missing component that is not `required`, both skeletons for a missing
/// one that is (every stat of the grid).
pub(super) fn stat(component: &Value, context: &Context2<'_>, required: bool) -> Option<Stat> {
    if !component.is_object() {
        return required.then_some(Stat {
            value: Shown::Skeleton,
            label: Shown::Skeleton,
        });
    }
    let fields = &component["fields"];
    let value = match resolve(&fields["value"], &[Kind::Text, Kind::Number], context) {
        None => Shown::Skeleton,
        Some(value) => Shown::Value(TextValue {
            text: match &value.value {
                FieldValue::Text(text) => text.clone(),
                FieldValue::Number(number) if value.presentation == "duration" => {
                    narrow_duration(*number)
                }
                FieldValue::Number(number) => compact_number(*number),
                FieldValue::Media { .. } => String::new(),
            },
            icon: resolve(&fields["icon"], &[Kind::Media], context).map(|icon| icon.value),
        }),
    };
    let label = if fields["label"].is_null() {
        Shown::Hidden
    } else {
        match resolve(&fields["label"], &[Kind::Text], context).map(|label| label.value) {
            Some(FieldValue::Text(text)) => Shown::Value(text),
            _ => Shown::Skeleton,
        }
    };
    Some(Stat { value, label })
}

/// A progress bar's count (`progressText_2E0EiK`: `max-width: 12ch`) on one line, cut short with an ellipsis, in
/// heading-xs/medium. `ch` is the width of "0" per px of font size.
pub(super) fn progress_count(count: String, ch: f32, color: Hsla) -> gpui::Div {
    div()
        .flex_none()
        .max_w(px(12. * ch * 14.))
        .truncate()
        .text_size(px(14.))
        .line_height(px(18.))
        .font_weight(FontWeight(500.))
        .text_color(color)
        .child(count)
}

/// `eq` of module 779300: a progress bar's share in percent, 0 to 100.
pub(super) fn progress_percent(current: Option<f64>, max: Option<f64>) -> f64 {
    let share = |value: f64| {
        if value.is_nan() {
            0.
        } else {
            (100. * value).round().clamp(0., 100.)
        }
    };
    match (current, max) {
        (None, _) => 0.,
        (Some(current), None) => share(current),
        (Some(_), Some(0.)) => 0.,
        (Some(current), Some(max)) => share(current / max),
    }
}

/// The config of an application (`getConfig`: the first one of the answer).
fn first_config(body: &Value) -> Option<&Value> {
    body.as_array()
        .and_then(|configs| configs.first())
        .or_else(|| {
            body["configs"]
                .as_array()
                .and_then(|configs| configs.first())
        })
}

/// The configs of a widget-config answer: the answer itself, its `configs` list, or the lists of its `configs` map by
/// application (the featured and developer answers).
fn configs_of(body: &Value) -> Vec<&Value> {
    match (body.as_array(), &body["configs"]) {
        (Some(configs), _) => configs.iter().collect(),
        (None, Value::Array(configs)) => configs.iter().collect(),
        (None, Value::Object(by_app)) => by_app
            .values()
            .filter_map(Value::as_array)
            .flatten()
            .collect(),
        _ => Vec::new(),
    }
}

/// `getAssets` of `ApplicationAssetsV2Store` (module 29496): the `resolved_assets` of every config of `app` over the
/// answers in the order they are given. An asset takes its key when the key has none yet or its `updated_at` is newer
/// than the one the key had before that answer; within one answer the later asset of a key wins.
pub(super) fn merged_assets<'a>(
    app: &str,
    answers: impl IntoIterator<Item = &'a Value>,
) -> Vec<Value> {
    let time = |asset: &Value| {
        asset["updated_at"]
            .as_str()
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
    };
    let mut merged: Vec<Value> = Vec::new();
    for answer in answers {
        let fresh: Vec<&Value> = configs_of(answer)
            .into_iter()
            .filter(|config| config["application_id"].as_str().is_none_or(|id| id == app))
            .filter_map(|config| config["resolved_assets"].as_array())
            .flatten()
            .filter(|asset| {
                let key = &asset["key"];
                match merged.iter().find(|held| &held["key"] == key) {
                    None => true,
                    Some(held) => {
                        matches!((time(asset), time(held)), (Some(new), Some(old)) if new > old)
                    }
                }
            })
            .collect();
        for asset in fresh {
            match merged.iter_mut().find(|held| held["key"] == asset["key"]) {
                Some(held) => *held = asset.clone(),
                None => merged.push(asset.clone()),
            }
        }
    }
    merged
}

/// The header of an application widget (`H` of module 591410): the name and the `getIconURL(16)` of the application
/// record (ApplicationStore, module 587895). A featured app's known name and icon stand in until a record arrives;
/// otherwise the name is the skeleton bar and the icon the grey square, never the id.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Header {
    pub name: Option<String>,
    pub icon_url: Option<String>,
}

/// The header of `app` from its record, drawn at `scale` (`getGameAssetURL` of module 486020: `kr(16 * dpr)`).
pub(super) fn header(app: &str, record: Option<&Value>, scale: f32) -> Header {
    let featured = super::profile_editor::widgets::featured_app(app);
    match record {
        Some(record) => Header {
            name: record["name"].as_str().map(str::to_owned),
            icon_url: record["icon"]
                .as_str()
                .filter(|hash| !hash.is_empty())
                .map(|hash| super::cdn::app_icon(app, hash, super::cdn::side_for(16., scale))),
        },
        None => Header {
            name: featured.as_ref().map(|(name, _)| (*name).to_owned()),
            icon_url: featured.map(|(_, url)| url),
        },
    }
}

/// The application a widget-config answer carries for `app`: a config's `application` (module 382483 `un`), the
/// configs being the answer itself or its `configs`, or the featured and developer answers' `applications` (module
/// 587895 `m`).
fn config_application<'a>(body: &'a Value, app: &str) -> Option<&'a Value> {
    let named = |record: &&Value| record["id"].as_str() == Some(app);
    body.as_array()
        .or_else(|| body["configs"].as_array())
        .into_iter()
        .flatten()
        .map(|config| &config["application"])
        .find(named)
        .or_else(|| body["applications"].as_array()?.iter().find(named))
}

/// `textPlaceholder_zEJODa` (module 58266): the skeleton bar of a name not known yet, `.8lh` tall with `.1lh` above and
/// below, `width` wide, `--background-mod-normal` with `--radius-sm` corners.
pub(super) fn text_placeholder(width: f32, line: f32, palette: &Palette) -> gpui::Div {
    div()
        .flex_none()
        .w(px(width))
        .h(px(0.8 * line))
        .my(px(0.1 * line))
        .rounded(px(super::theme_radii().sm_or(8.)))
        .bg(palette.token("--background-mod-normal"))
}

/// `1ch` of the UI font at medium weight per pixel of font size: the width of "0".
pub(super) fn ch_per_px(system: &gpui::TextSystem) -> f32 {
    let mut font = gpui::font(super::ui_font());
    font.weight = FontWeight(500.);
    let font = system.resolve_font(&font);
    f32::from(system.layout_width(font, px(100.), '0')) / 100.
}

/// The identity of `user` for `app` (`getUserIdentityByApplication`).
fn identity<'a>(body: &'a Value, app: &str) -> Option<&'a Value> {
    body["identities"]
        .as_array()?
        .iter()
        .find(|identity| identity["application_id"].as_str() == Some(app))
}

fn opaque_over(base: Rgba, over: Rgba) -> Rgba {
    super::profile_theme::blend_over(base, over)
}

impl Root {
    /// Asks for what an application widget needs: the app's widget config and the person's identities.
    pub(super) fn request_app_widget(&mut self, user: Id, app: &str) {
        for (key, route) in [
            (
                format!("{CONFIG_PREFIX}{app}"),
                format!("/applications/{app}/widget-configs"),
            ),
            (
                format!("{IDENTITY_PREFIX}{user}"),
                format!("/users/{user}/application-identities?with_profiles=true"),
            ),
        ] {
            // A failed answer is asked again on the shared retry policy, so one blip does not hide the widget.
            self.retry_failed_fetch(&key);
            if !self.fetched.contains_key(&key) && self.requested.insert(key.clone()) {
                let _ = self
                    .requests
                    .send(crate::net::Request::Fetch { key, route });
            }
        }
        self.request_app_widget_record(app);
    }

    /// Asks for what a widget's header shows: the application record (`h(applicationId)` of module 429913,
    /// `GET /applications/public`), then its icon and game.
    pub(super) fn request_app_widget_record(&mut self, app: &str) {
        if let Ok(id) = app.parse() {
            self.request_public_application(id);
        }
        self.request_app_widget_header(app);
    }

    /// The application record of a widget's header: the `/applications/public` answer, else the application a
    /// widget-config answer carries.
    pub(super) fn app_widget_record(&self, app: &str) -> Option<&Value> {
        self.fetched
            .get(&format!("presence-app:{app}"))
            .and_then(Value::as_array)
            .and_then(|records| records.iter().find(|record| record["id"].as_str() == Some(app)))
            .or_else(|| {
                [
                    format!("{CONFIG_PREFIX}{app}"),
                    "widget-configs:featured".to_owned(),
                    "widget-configs:developer".to_owned(),
                ]
                .iter()
                .find_map(|key| config_application(self.fetched.get(key)?, app))
            })
    }

    /// The header of `app`'s widget as the window draws it.
    pub(super) fn app_widget_header(&self, app: &str) -> Header {
        header(
            app,
            self.app_widget_record(app),
            super::media_image::pixel_ratio(),
        )
    }

    /// Asks for the header's icon once the record names it, and for the `/games` record of the record's canonical
    /// game (`useGame(getCanonicalGameId())`, module 454908), which makes the header a link to the game profile.
    fn request_app_widget_header(&mut self, app: &str) {
        if let Some(url) = self.app_widget_header(app).icon_url {
            self.request_image(url.clone(), url);
        }
        if let Some(game) = self
            .app_widget_record(app)
            .and_then(super::inventory_popout::canonical_game_id)
            .map(str::to_owned)
        {
            self.request_game_records_batch(&[game]);
        }
    }

    /// An `/applications/public` answer for `app` arrived: a widget showing it asks for its header icon.
    pub(super) fn app_widget_record_answered(&mut self, app: &str) {
        if self.requested.contains(&format!("{CONFIG_PREFIX}{app}")) {
            self.request_app_widget_header(app);
        }
    }

    /// The canonical game of `app`'s widget once its `/games` record arrived: the header and the card's View Game
    /// Profile row then open it.
    pub(super) fn app_widget_game(&self, app: &str) -> Option<String> {
        let game = super::inventory_popout::canonical_game_id(self.app_widget_record(app)?)?;
        self.fetched
            .get(&format!("{}{game}", super::game_profile::KEY_PREFIX))
            .and_then(Value::as_array)
            .is_some_and(|games| !games.is_empty())
            .then(|| game.to_owned())
    }

    /// `openGameProfileModal` of module 692969: the game profile of a game `shouldOpenGameProfile` allows.
    pub(super) fn open_app_widget_game(&mut self, game: String, cx: &mut Context<Self>) {
        if self.game_profile_available(&game) {
            self.open_game_profile(game, cx);
        }
    }

    /// The game of the application widget `widget` on `user`'s Board, for its card's View Game Profile row.
    pub(super) fn profile_widget_game(&self, user: Id, widget: Id) -> Option<String> {
        let widgets = super::profile_editor::save::parse_widgets(
            self.fetched.get(&format!("profile:{user}"))?,
        );
        widgets
            .iter()
            .find(|entry| entry.id.as_deref().and_then(|id| id.parse::<Id>().ok()) == Some(widget))
            .and_then(|entry| match &entry.data {
                super::profile_editor::save::WidgetData::Application { application_id } => {
                    self.app_widget_game(application_id)
                }
                _ => None,
            })
    }

    /// The assets of `app`'s widget: the featured, developer and per-app answers merged as module 29496 does.
    fn app_widget_assets(&self, app: &str) -> Vec<Value> {
        let own = format!("{CONFIG_PREFIX}{app}");
        merged_assets(
            app,
            ["widget-configs:featured", "widget-configs:developer", own.as_str()]
                .into_iter()
                .filter_map(|key| self.fetched.get(key)),
        )
    }

    /// `headerTitle_zEJODa`: the app's 16px icon (2px corners, the `appIconPlaceholder_zEJODa` square without one) and
    /// its name in body-sm/medium (the 15ch `textPlaceholder_zEJODa` bar without one), 4px apart, 24px tall. With a
    /// game record it is `clickable_zEJODa`: the pointer, an underline on hover, and a click opens the game profile.
    pub(super) fn app_widget_header_element(
        &self,
        app: &str,
        ch: f32,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Header { name, icon_url } = self.app_widget_header(app);
        let icon = icon_url.and_then(|url| self.images.get(&url).cloned());
        let title = div()
            .h(px(24.))
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                div()
                    .size(px(16.))
                    .flex_none()
                    .rounded(px(2.))
                    .overflow_hidden()
                    .bg(palette.token("--background-mod-subtle"))
                    .children(icon.map(|icon| img(icon).size(px(16.)).rounded(px(2.)))),
            )
            .child(match name {
                Some(name) => div()
                    .text_size(px(14.))
                    .line_height(px(18.))
                    .font_weight(FontWeight(500.))
                    .text_color(palette.token("--text-default"))
                    .child(name)
                    .into_any_element(),
                None => text_placeholder(15. * ch * 14., 18., palette).into_any_element(),
            });
        match self.app_widget_game(app) {
            Some(game) => title
                .id(SharedString::from(format!("app-widget-game-{app}")))
                .cursor_pointer()
                .hover(|style| style.underline())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_app_widget_game(game.clone(), cx);
                }))
                .into_any_element(),
            None => title.into_any_element(),
        }
    }

    /// A config or identity answer arrived: keep it and ask for the pictures it names.
    pub(super) fn app_widget_fetched(&mut self, key: String, body: Value, cx: &mut Context<Self>) {
        let app = key.strip_prefix(CONFIG_PREFIX).map(str::to_owned);
        let mut urls = Vec::new();
        for identity in body["identities"].as_array().into_iter().flatten() {
            let data = identity_data(&identity["profile"]);
            for value in data.values() {
                if let FieldValue::Media { url, .. } = value
                    && !url.is_empty()
                {
                    urls.push(url.clone());
                }
            }
        }
        self.fetched.insert(key, body);
        if let Some(app) = &app {
            urls.extend(
                self.app_widget_assets(app)
                    .iter()
                    .map(|asset| asset_url(app, asset)),
            );
        }
        for url in urls {
            self.request_image(url.clone(), url);
        }
        // The config's application fills the header before the record's own answer.
        if let Some(app) = app {
            self.request_app_widget_header(&app);
        }
        cx.notify();
    }

    /// The application widget of `user` for `app`, laid out from its config (591410): none until the config arrived,
    /// or when it lacks the top or the bottom surface. Fields resolve against the person's identity for the app and
    /// show skeletons while it is unknown.
    pub(super) fn app_widget_body(
        &self,
        user: Id,
        app: &str,
        card_width: f32,
        ch: f32,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let config = first_config(self.fetched.get(&format!("{CONFIG_PREFIX}{app}"))?)?;
        let top = &config["surfaces"]["widget_top"];
        let bottom = &config["surfaces"]["widget_bottom"];
        if !top.is_object() || !bottom.is_object() {
            return None;
        }
        let data = self
            .fetched
            .get(&format!("{IDENTITY_PREFIX}{user}"))
            .and_then(|body| identity(body, app))
            .map(|identity| identity_data(&identity["profile"]))
            .unwrap_or_default();
        let assets = self.app_widget_assets(app);
        let context = Context2 {
            app,
            data: &data,
            assets: &assets,
        };
        let strong: Hsla = palette.token("--text-default").into();
        let subtle: Hsla = palette.token("--text-subtle").into();
        let picture = |value: &FieldValue| match value {
            FieldValue::Media { url, .. } => self.images.get(url).cloned(),
            _ => None,
        };
        // `v` of module 886100: the skeleton bar `width` ch wide in a `font` px font on a `line` px line.
        let skeleton =
            |width: f32, font: f32, line: f32| text_placeholder(width * ch * font, line, palette);
        // `imageSkeleton_BQi7pE` / `imageSkeleton_jlRl3z`: an 85px square on the right, 12px below the header and
        // 16px above the line.
        let image_skeleton = || {
            div()
                .flex_none()
                .mt(px(12.))
                .mb(px(16.))
                .size(px(85.))
                .rounded(px(super::theme_radii().sm_or(8.)))
                .bg(palette.token("--background-mod-normal"))
        };
        let header = self.app_widget_header_element(app, ch, palette, cx);
        // `Z` of module 886100: the title (body-lg/medium) and three subtitles (body-sm/normal, text-subtle), 2px
        // apart, the title 4px above them, inside 32px above and below (`content_rafRmG`). A line's icon is a
        // line-tall square on its right (`icon_LCl4XD`).
        let line = |component: &Value,
                    required: bool,
                    size: f32,
                    height: f32,
                    weight: f32,
                    tint: Hsla| {
            match text_line(component, &context, required) {
                Shown::Hidden => None,
                Shown::Skeleton => Some(skeleton(15., size, height).into_any_element()),
                Shown::Value(TextValue { text, icon }) => Some(
                    div()
                        .min_w(px(0.))
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(
                            div()
                                .min_w(px(0.))
                                .line_clamp(2)
                                .text_size(px(size))
                                .line_height(px(height))
                                .font_weight(FontWeight(weight))
                                .text_color(tint)
                                .child(text),
                        )
                        .children(icon.as_ref().and_then(picture).map(|icon| {
                            img(icon)
                                .size(px(height))
                                .flex_none()
                                .object_fit(gpui::ObjectFit::Contain)
                        }))
                        .into_any_element(),
                ),
            }
        };
        let components = &top["components"];
        let texts = div()
            .min_w(px(0.))
            .overflow_hidden()
            .py(px(32.))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(2.))
            .children(
                line(&components["title"], true, 20., 24., 500., strong)
                    .map(|title| div().mb(px(4.)).child(title)),
            )
            .children(line(&components["subtitle_1"], false, 14., 18., 400., subtle))
            .children(line(&components["subtitle_2"], false, 14., 18., 400., subtle))
            .children(line(&components["subtitle_3"], false, 14., 18., 400., subtle));
        let column = (card_width - 32. - 4.) / 2.;
        let texts_column = div()
            .w(px(column))
            .flex()
            .flex_col()
            .justify_center()
            .child(texts);
        let top_element = match top["layout"].as_str() {
            // `en`: the hero picture fills the right column up to the card's top and right edges, its left side
            // fading into the card (`imageFadeToLeftMask_sIDBpr`); without one, the image skeleton.
            Some("widget_top_hero") => {
                let hero = resolve(
                    &components["hero_image"]["fields"]["image"],
                    &[Kind::Media],
                    &context,
                );
                let fade = opaque_over(
                    palette.token("--background-base-lower"),
                    palette.token("--user-profile-overlay-background"),
                );
                let mut clear = fade;
                clear.a = 0.;
                let art = hero.as_ref().and_then(|hero| {
                    let FieldValue::Media { width, height, .. } = hero.value else {
                        return None;
                    };
                    let image = picture(&hero.value)?;
                    let art_width = column + 16.;
                    Some(
                        div()
                            .absolute()
                            .top_0()
                            .right_0()
                            .bottom_0()
                            .w(px(art_width))
                            .rounded_tr(px(16.))
                            .overflow_hidden()
                            .child(
                                img(image)
                                    .w(px(art_width))
                                    .h(px(art_width * (height / width.max(1.)) as f32))
                                    .rounded_tr(px(16.)),
                            )
                            .child(div().absolute().inset_0().bg(linear_gradient(
                                90.,
                                linear_color_stop(fade, 0.),
                                linear_color_stop(clear, 1.),
                            ))),
                    )
                });
                div()
                    .relative()
                    .pt(px(12.))
                    .px(px(16.))
                    .flex()
                    .flex_col()
                    .children(art)
                    .child(header)
                    .child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .child(texts_column)
                            .when(hero.is_none(), |row| {
                                row.child(
                                    div()
                                        .w(px(column))
                                        .flex()
                                        .justify_end()
                                        .items_start()
                                        .child(image_skeleton()),
                                )
                            }),
                    )
                    .into_any_element()
            }
            // `ee`: the contained picture in a bordered box on the right (`image_jlRl3z`, at most 150px, square);
            // without one, the image skeleton.
            _ => {
                let contained = resolve(
                    &components["contained_image"]["fields"]["image"],
                    &[Kind::Media],
                    &context,
                );
                let size = column.min(150.);
                let image = match contained {
                    Some(value) => div()
                        .mt(px(12.))
                        .mb(px(16.))
                        .size(px(size))
                        .rounded(px(12.))
                        .border_1()
                        .border_color(palette.token("--border-subtle"))
                        .bg(palette.token("--background-mod-subtle"))
                        .overflow_hidden()
                        .children(picture(&value.value).map(|image| {
                            img(image)
                                .size(px(size))
                                .rounded(px(11.))
                                .object_fit(gpui::ObjectFit::Contain)
                        })),
                    None => image_skeleton(),
                };
                div()
                    .pt(px(12.))
                    .px(px(16.))
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(
                        div().flex().gap(px(4.)).child(texts_column).child(
                            div()
                                .w(px(column))
                                .flex()
                                .justify_end()
                                .items_start()
                                .child(image),
                        ),
                    )
                    .into_any_element()
            }
        };
        let bottom_components = &bottom["components"];
        let text_of = |field: &Value| {
            resolve(field, &[Kind::Text], &context).and_then(|value| match value.value {
                FieldValue::Text(text) => Some(text),
                _ => None,
            })
        };
        let bottom_element: Option<AnyElement> = match bottom["layout"].as_str() {
            // `Y`: six stats in a 3x2 grid, 24px apart, 24px above and 16px around (`statsGrid_JTy5Cu`). Every stat
            // is required: a missing one is its two skeletons (`q`: value 8ch, label 6ch).
            Some("widget_bottom_stats") => {
                let stats: Vec<AnyElement> = (1..=6)
                    .map(|index| {
                        let Stat { value, label } =
                            stat(&bottom_components[format!("stat_{index}")], &context, true)
                                .unwrap_or(Stat {
                                    value: Shown::Skeleton,
                                    label: Shown::Skeleton,
                                });
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(match value {
                                // `value_F2gMkz`: the value and its icon, 2px apart.
                                Shown::Value(TextValue { text, icon }) => div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .min_w(px(0.))
                                            .line_clamp(2)
                                            .text_size(px(14.))
                                            .line_height(px(18.))
                                            .font_weight(FontWeight(500.))
                                            .text_color(strong)
                                            .child(text),
                                    )
                                    .children(icon.as_ref().and_then(picture).map(|icon| {
                                        img(icon)
                                            .size(px(18.))
                                            .flex_none()
                                            .object_fit(gpui::ObjectFit::Contain)
                                    }))
                                    .into_any_element(),
                                _ => skeleton(8., 14., 18.).into_any_element(),
                            })
                            .children(match label {
                                Shown::Value(label) => Some(
                                    div()
                                        .line_clamp(2)
                                        .text_size(px(12.))
                                        .line_height(px(16.))
                                        .text_color(subtle)
                                        .child(label)
                                        .into_any_element(),
                                ),
                                Shown::Skeleton => Some(skeleton(6., 12., 16.).into_any_element()),
                                Shown::Hidden => None,
                            })
                            .into_any_element()
                    })
                    .collect();
                Some(
                    div()
                        .pt(px(24.))
                        .px(px(16.))
                        .pb(px(16.))
                        .flex()
                        .flex_col()
                        .gap(px(24.))
                        .children({
                            let mut cells = stats.into_iter();
                            (0..2)
                                .map(move |_| {
                                    div()
                                        .flex()
                                        .gap(px(24.))
                                        .children(cells.by_ref().take(3).collect::<Vec<_>>())
                                })
                                .collect::<Vec<_>>()
                        })
                        .into_any_element(),
                )
            }
            // `J`: the objective's 48px picture beside its name, description and the bar (6px, `--icon-strong` on
            // `--opacity-32`), the count on the right, at most 12ch on one line (`progressText_2E0EiK`). An
            // unresolved name or description is a 15ch skeleton, an unresolved count a 4ch one.
            Some("widget_bottom_progress") => {
                let objective = &bottom_components["objective"]["fields"];
                let progress = &bottom_components["progress"]["fields"];
                let number_of = |field: &Value| {
                    resolve(field, &[Kind::Number], &context).and_then(|value| match value.value {
                        FieldValue::Number(number) => Some(number),
                        _ => None,
                    })
                };
                let (current, max) = (number_of(&progress["current"]), number_of(&progress["max"]));
                let percent = progress_percent(current, max);
                let count = current.map(|current| match max {
                    Some(max) => format!("{current}/{max}"),
                    None => format!("{percent}%"),
                });
                let image = resolve(&objective["image"], &[Kind::Media], &context)
                    .and_then(|value| picture(&value.value));
                let name = match text_of(&objective["name"]) {
                    Some(name) => div()
                        .line_clamp(2)
                        .text_size(px(14.))
                        .line_height(px(18.))
                        .font_weight(FontWeight(500.))
                        .text_color(strong)
                        .child(name)
                        .into_any_element(),
                    None => skeleton(15., 14., 18.).into_any_element(),
                };
                let description = match text_of(&objective["description"]) {
                    Some(text) => div()
                        .line_clamp(2)
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .font_weight(FontWeight(500.))
                        .text_color(subtle)
                        .child(text)
                        .into_any_element(),
                    None => skeleton(15., 12., 16.).into_any_element(),
                };
                let count = match count {
                    Some(count) => progress_count(count, ch, strong).into_any_element(),
                    None => skeleton(4., 14., 18.).into_any_element(),
                };
                Some(
                    div()
                        .pt(px(24.))
                        .px(px(16.))
                        .pb(px(16.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .size(px(48.))
                                .flex_none()
                                .rounded(px(8.))
                                .border_1()
                                .border_color(palette.token("--border-subtle"))
                                .bg(palette.token("--background-mod-subtle"))
                                .overflow_hidden()
                                .children(image.map(|image| {
                                    img(image)
                                        .size(px(46.))
                                        .rounded(px(7.))
                                        .object_fit(gpui::ObjectFit::Contain)
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(6.))
                                        .rounded(px(12.))
                                        .bg(palette.token("--opacity-32"))
                                        .child(
                                            div()
                                                .h(px(6.))
                                                .w(relative((percent / 100.) as f32))
                                                .rounded(px(12.))
                                                .bg(palette.token("--icon-strong")),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .justify_between()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .flex()
                                                .flex_col()
                                                .child(name)
                                                .child(description),
                                        )
                                        .child(count),
                                ),
                        )
                        .into_any_element(),
                )
            }
            // `F`: four items in two columns, each a 48px picture (the `collectionItemImagePlaceholder_xc-26D` square
            // without one) beside its name and description (6ch and 10ch skeletons).
            Some("widget_bottom_collection") => {
                let cell = (card_width - 32. - 16.) / 2.;
                let items: Vec<AnyElement> = (1..=4)
                    .map(|index| {
                        let fields = &bottom_components[format!("item_{index}")]["fields"];
                        let image = resolve(&fields["image"], &[Kind::Media], &context);
                        let tile = if image.is_some() {
                            "--background-mod-subtle"
                        } else {
                            "--background-mod-normal"
                        };
                        let image = image.and_then(|value| picture(&value.value));
                        let name = match text_of(&fields["name"]) {
                            Some(name) => div()
                                .line_clamp(2)
                                .text_size(px(14.))
                                .line_height(px(18.))
                                .font_weight(FontWeight(500.))
                                .text_color(strong)
                                .child(name)
                                .into_any_element(),
                            None => skeleton(6., 14., 18.).into_any_element(),
                        };
                        let description = match text_of(&fields["description"]) {
                            Some(text) => div()
                                .line_clamp(2)
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .font_weight(FontWeight(500.))
                                .text_color(subtle)
                                .child(text)
                                .into_any_element(),
                            None => skeleton(10., 12., 16.).into_any_element(),
                        };
                        div()
                            .w(px(cell))
                            .flex()
                            .gap(px(12.))
                            .child(
                                div()
                                    .size(px(48.))
                                    .flex_none()
                                    .rounded(px(8.))
                                    .bg(palette.token(tile))
                                    .overflow_hidden()
                                    .children(image.map(|image| {
                                        img(image)
                                            .size(px(48.))
                                            .rounded(px(8.))
                                            .object_fit(gpui::ObjectFit::Contain)
                                    })),
                            )
                            .child(
                                div()
                                    .my_auto()
                                    .min_w(px(0.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(name)
                                    .child(description),
                            )
                            .into_any_element()
                    })
                    .collect();
                Some(
                    div()
                        .pt(px(24.))
                        .px(px(16.))
                        .pb(px(16.))
                        .flex()
                        .flex_wrap()
                        .gap(px(16.))
                        .children(items)
                        .into_any_element(),
                )
            }
            _ => None,
        };
        Some(
            div()
                .id(SharedString::from(format!("app-widget-{user}-{app}")))
                .flex()
                .flex_col()
                .child(top_element)
                // `divider_ZaYWLb` (404778 `c`): a thin `--border-subtle` line between the surfaces.
                .child(
                    div()
                        .w_full()
                        .h(px(1.))
                        .bg(palette.token("--border-subtle")),
                )
                .children(bottom_element)
                .into_any_element(),
        )
    }
}

/// Key prefix for `POST /applications/{appId}/widget/refresh` (module 164163 / 591410).
pub(super) const REFRESH_PREFIX: &str = "app-widget-refresh:";

/// Sync / Connect / Reconnect footer state for an Application Game Stats Widget (module 591410).
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum AppWidgetStateKind {
    Syncing,
    Connect {
        url: Option<String>,
        suggested: bool,
    },
    Reconnect {
        url: Option<String>,
        suggested: bool,
    },
}

/// Preview overlay state for `591410` Application Widget states.
#[derive(Clone, Debug)]
pub(super) struct AppWidgetStateOverlay {
    pub app_id: String,
    pub app_name: String,
    pub state: AppWidgetStateKind,
    pub refreshing: bool,
}

/// Maps HTTP status from `POST /applications/{appId}/widget/refresh` (`164163`) to (message, success).
pub fn refresh_response_toast(status: u16) -> (&'static str, bool) {
    match status {
        200..=299 => (dc_intl::t("um/5Kc"), true),
        429 => (dc_intl::t("T1n7hc"), false),
        403 => (dc_intl::t("30UxZU"), false),
        404 => (dc_intl::t("1UFWet"), false),
        503 => (dc_intl::t("ypKX9A"), false),
        _ => (dc_intl::t("BLKD4B"), false),
    }
}

impl Root {
    /// Sends `POST /applications/{appId}/widget/refresh` (module 164163 + 591410 `wzzjk9`).
    pub(super) fn request_app_widget_refresh(
        &mut self,
        app_id: &str,
        cx: &mut gpui::Context<Self>,
    ) {
        if let Some(ov) = self.app_widget_state_overlay.as_mut() {
            ov.refreshing = true;
        }
        let _ = self.requests.send(crate::net::Request::Rest {
            key: Some(format!("{REFRESH_PREFIX}{app_id}")),
            method: reqwest::Method::POST,
            route: format!("/applications/{app_id}/widget/refresh"),
            body: None,
        });
        cx.notify();
    }

    /// Handles `POST /applications/{appId}/widget/refresh` responses (module 164163).
    pub(super) fn handle_app_widget_refresh_response(
        &mut self,
        body: &Value,
        cx: &mut gpui::Context<Self>,
    ) {
        if let Some(ov) = self.app_widget_state_overlay.as_mut() {
            ov.refreshing = false;
        }
        let status = body["status"]
            .as_u64()
            .unwrap_or(if body["ok"] == true { 200 } else { 500 }) as u16;
        let (msg, ok) = refresh_response_toast(status);
        self.put_app_toast(msg.to_owned(), ok, cx);
        cx.notify();
    }

    /// Renders a `591410` Game Stats Application Widget in Syncing, Connect, or Reconnect state,
    /// including `ajHoOr` ("View Game Profile") and `wzzjk9` ("Refresh") manage actions.
    pub(super) fn render_app_widget_state_card(
        &self,
        app_id: &str,
        app_name: &str,
        state: &AppWidgetStateKind,
        refreshing: bool,
        cx: &mut gpui::Context<Self>,
    ) -> AnyElement {
        let app_id_owned = app_id.to_owned();
        let suggested = matches!(
            state,
            AppWidgetStateKind::Connect {
                suggested: true,
                ..
            } | AppWidgetStateKind::Reconnect {
                suggested: true,
                ..
            }
        );
        let body: AnyElement = match state {
            AppWidgetStateKind::Syncing => div()
                .p(px(14.))
                .rounded(px(8.))
                .bg(super::color("--background-base-lower"))
                .border_1()
                .border_color(super::color("--border-subtle"))
                .flex()
                .items_center()
                .gap(px(10.))
                .child(super::icon("webhook_clock", 18., "--icon-subtle"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .text_color(super::color("--text-muted"))
                        .child(dc_intl::t("z5K4Uv")),
                )
                .into_any_element(),
            AppWidgetStateKind::Connect { url, .. } | AppWidgetStateKind::Reconnect { url, .. } => {
                let is_reconnect = matches!(state, AppWidgetStateKind::Reconnect { .. });
                let title = dc_intl::t(if is_reconnect { "9WarGY" } else { "UDPRLO" });
                let subtitle = dc_intl::t(if is_reconnect { "qgxnKe" } else { "OW/2al" });
                let cta = dc_intl::t(if is_reconnect { "vD60Pv" } else { "S0W8Z5" });
                let link = url.clone();
                div()
                    .p(px(14.))
                    .rounded(px(8.))
                    .bg(super::color("--background-base-lower"))
                    .border_1()
                    .border_color(super::color("--border-subtle"))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight(600.))
                                    .text_color(super::color("--text-strong"))
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(16.))
                                    .text_color(super::color("--text-muted"))
                                    .child(subtitle),
                            ),
                    )
                    .child(
                        div()
                            .id(gpui::SharedString::from(format!(
                                "app-widget-link-{app_id}"
                            )))
                            .h(px(34.))
                            .px(px(14.))
                            .rounded(px(8.))
                            .bg(super::color("--control-primary-background-default"))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(13.))
                            .font_weight(FontWeight(600.))
                            .text_color(super::color("--control-primary-text-default"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(u) = link.as_deref() {
                                    cx.open_url(u);
                                } else {
                                    this.open_settings_page("connections", cx);
                                }
                            }))
                            .child(cta),
                    )
                    .into_any_element()
            }
        };

        div()
            .w(px(440.))
            .rounded(px(12.))
            .bg(super::color("--background-surface-high"))
            .border_1()
            .border_color(super::color("--border-subtle"))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .when(suggested, |card| {
                card.child(
                    div()
                        .text_size(px(11.))
                        .font_weight(FontWeight(700.))
                        .text_color(super::color("--text-muted"))
                        .child(dc_intl::t("zMUr6Z")),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_none().child(super::icon(
                                "bot_game_controller",
                                18.,
                                "--icon-strong",
                            )))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight(700.))
                                    .text_color(super::color("--text-strong"))
                                    .child(gpui::SharedString::from(app_name.to_owned())),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .id(gpui::SharedString::from(format!(
                                        "app-widget-profile-{app_id}"
                                    )))
                                    .px(px(8.))
                                    .py(px(4.))
                                    .rounded(px(6.))
                                    .bg(super::color("--control-secondary-background-default"))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .text_size(px(12.))
                                    .text_color(super::color("--control-secondary-text-default"))
                                    .child(super::icon("bot_game_controller", 14., "--icon-subtle"))
                                    .child(dc_intl::t("ajHoOr")),
                            )
                            .child(
                                div()
                                    .id(gpui::SharedString::from(format!(
                                        "app-widget-refresh-{app_id}"
                                    )))
                                    .px(px(8.))
                                    .py(px(4.))
                                    .rounded(px(6.))
                                    .bg(super::color("--control-secondary-background-default"))
                                    .when(!refreshing, |s| s.cursor_pointer())
                                    .when(refreshing, |s| s.opacity(0.5))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .text_size(px(12.))
                                    .text_color(super::color("--control-secondary-text-default"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !refreshing {
                                            this.request_app_widget_refresh(&app_id_owned, cx);
                                        }
                                    }))
                                    .child(super::icon("clips_retry", 14., "--icon-subtle"))
                                    .child(dc_intl::t("wzzjk9")),
                            ),
                    ),
            )
            .child(body)
            .into_any_element()
    }

    /// Overlay layer for `591410` Game Stats Widget sync/connect/reconnect preview & live modal.
    pub(super) fn app_widget_state_overlay_layer(
        &self,
        cx: &mut gpui::Context<Self>,
    ) -> Option<AnyElement> {
        let ov = self.app_widget_state_overlay.as_ref()?;
        let card = self.render_app_widget_state_card(
            &ov.app_id,
            &ov.app_name,
            &ov.state,
            ov.refreshing,
            cx,
        );
        Some(
            gpui::deferred(
                div()
                    .id("app-widget-state-backdrop")
                    .occlude()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(gpui::rgba(0x000000b3))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.app_widget_state_overlay = None;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id("app-widget-state-card-wrap")
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(card),
                    ),
            )
            .with_priority(6)
            .into_any_element(),
        )
    }

    /// Capture helper: `app-widget-state [syncing|connect|reconnect|close]`.
    #[cfg(feature = "capture")]
    pub(crate) fn script_app_widget_state(
        &mut self,
        mode: &str,
        cx: &mut gpui::Context<Self>,
    ) -> String {
        let state = match mode.trim() {
            "syncing" => AppWidgetStateKind::Syncing,
            "reconnect" => AppWidgetStateKind::Reconnect {
                url: None,
                suggested: true,
            },
            "close" => {
                self.app_widget_state_overlay = None;
                cx.notify();
                return "app-widget-state: closed".into();
            }
            _ => AppWidgetStateKind::Connect {
                url: None,
                suggested: true,
            },
        };
        self.app_widget_state_overlay = Some(AppWidgetStateOverlay {
            app_id: "1402418703554842694".into(),
            app_name: "League of Legends".into(),
            state,
            refreshing: false,
        });
        cx.notify();
        format!("app-widget-state: {}", mode.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn profile() -> Value {
        json!({
            "username": "Player",
            "data": {
                "primary": {
                    "season": "Season 1",
                    "rank_name": "Gold",
                    "playtime_hours": 1.5,
                    "total_kills": 12345,
                    "portrait": {"url": "u", "proxy_url": "https://media.example/p.png", "loading_state": 2,
                                 "width": 10, "height": 20},
                    "empty_picture": {"url": "u", "proxy_url": "p", "loading_state": 2, "width": 0, "height": 0}
                },
                "dynamic": [{"type": 2, "name": "level", "value": 7}]
            }
        })
    }

    #[test]
    fn identity_data_reads_names_numbers_and_sized_pictures() {
        let data = identity_data(&profile());
        assert_eq!(data["username"], FieldValue::Text("Player".to_owned()));
        assert_eq!(data["total_kills"], FieldValue::Number(12345.));
        assert_eq!(data["level"], FieldValue::Number(7.));
        assert!(
            matches!(&data["portrait"], FieldValue::Media { url, .. } if url == "https://media.example/p.png")
        );
        assert!(!data.contains_key("empty_picture"));
    }

    #[test]
    fn fields_resolve_from_data_strings_and_assets_with_fallbacks() {
        let data = identity_data(&profile());
        let assets = vec![
            json!({"key": "Hero", "asset_id": "9", "metadata": {"width": 300, "height": 600}}),
        ];
        let context = Context2 {
            app: "5",
            data: &data,
            assets: &assets,
        };
        let text = resolve(
            &json!({"value_type": "data", "presentation_type": "text", "value": "rank_name"}),
            &[Kind::Text],
            &context,
        )
        .unwrap();
        assert_eq!(text.value, FieldValue::Text("Gold".to_owned()));
        // Hours shown as a duration are milliseconds.
        let played = resolve(
            &json!({"value_type": "data", "presentation_type": "duration", "value": "playtime_hours"}),
            &[Kind::Number],
            &context,
        )
        .unwrap();
        assert_eq!(played.value, FieldValue::Number(5_400_000.));
        assert_eq!(narrow_duration(5_400_000.), "1h 30m");
        let fallback = resolve(
            &json!({"value_type": "data", "presentation_type": "image", "value": "missing",
                    "fallback": {"value_type": "application_asset", "presentation_type": "image", "value": "Hero"}}),
            &[Kind::Media],
            &context,
        )
        .unwrap();
        assert_eq!(
            fallback.value,
            FieldValue::Media {
                url: "https://cdn.discordapp.com/app-assets/5/9.webp?size=300".to_owned(),
                width: 300.,
                height: 600.
            }
        );
        // A number is not text.
        assert!(
            resolve(
                &json!({"value_type": "data", "presentation_type": "text", "value": "total_kills"}),
                &[Kind::Text],
                &context
            )
            .is_none()
        );
        let line = text_line(
            &json!({"fields": {
                "text": {"value_type": "data", "presentation_type": "text", "value": "rank_name"},
                "label": {"value_type": "data", "presentation_type": "text", "value": "season"}
            }}),
            &context,
            false,
        );
        assert_eq!(
            line,
            Shown::Value(TextValue {
                text: "Season 1: Gold".to_owned(),
                icon: None
            })
        );
        let kos = stat(
            &json!({"fields": {
                "value": {"value_type": "data", "presentation_type": "number", "value": "total_kills"},
                "label": {"value_type": "custom_string", "presentation_type": "text", "value": "KOs"}
            }}),
            &context,
            true,
        )
        .unwrap();
        assert_eq!(
            kos,
            Stat {
                value: Shown::Value(TextValue {
                    text: "12K".to_owned(),
                    icon: None
                }),
                label: Shown::Value("KOs".to_owned()),
            }
        );
    }

    /// D3 of the findings: `e("en-US").format(x)` of module 108089 as the official client prints it.
    #[test]
    fn compact_numbers_match_the_official_formatter() {
        for (value, official) in [
            (0., "0"),
            (0.25, "0.25"),
            (0.85, "0.85"),
            (0.123, "0.12"),
            (1.25, "1.2"),
            (1.5, "1.5"),
            (9.99, "9.9"),
            (12., "12"),
            (88., "88"),
            (999., "999"),
            (1000., "1K"),
            (1234., "1.2K"),
            (1999., "1.9K"),
            (12345., "12K"),
            (99999., "99K"),
            (123_456., "123K"),
            (999_999., "999K"),
            (1_000_000., "1M"),
            (1_234_567., "1.2M"),
            (1.5e9, "1.5B"),
            (2.5e12, "2.5T"),
            (1.5e15, "1500T"),
            (-1234., "-1.3K"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "\u{221e}"),
        ] {
            assert_eq!(compact_number(value), official, "{value}");
        }
        // Five integer digits before the unit take a separator.
        assert_eq!(compact_number(1.5e16), "15,000T");
    }

    /// D3 of the findings: `Intl.DurationFormat("en-US", {style: "narrow"})` over 886100's split.
    #[test]
    fn durations_match_the_official_formatter() {
        for (ms, official) in [
            (0., ""),
            (500., "500ms"),
            (1000., "1s"),
            (61_000., "1m 1s"),
            (3_600_000., "1h"),
            (4_932_000., "1h 22m 12s"),
            (1234. * 3_600_000. + 5000., "1,234h 5s"),
            (2.5 * 3_600_000., "2h 30m"),
        ] {
            assert_eq!(narrow_duration(ms), official, "{ms}");
        }
    }

    #[test]
    fn unresolved_fields_show_skeletons_and_stats_carry_their_icon() {
        let data = identity_data(&profile());
        let context = Context2 {
            app: "5",
            data: &data,
            assets: &[],
        };
        let missing = json!({"value_type": "data", "presentation_type": "text", "value": "nothing"});
        // `Hx`: a missing title is the skeleton, a missing subtitle nothing, a line that resolves nothing the skeleton.
        assert_eq!(text_line(&Value::Null, &context, true), Shown::Skeleton);
        assert_eq!(text_line(&Value::Null, &context, false), Shown::Hidden);
        assert_eq!(
            text_line(&json!({"fields": {"text": missing}}), &context, false),
            Shown::Skeleton
        );
        // `CZ`: a missing required stat is two skeletons; an unresolved label is one, an absent label nothing.
        assert_eq!(
            stat(&Value::Null, &context, true),
            Some(Stat {
                value: Shown::Skeleton,
                label: Shown::Skeleton
            })
        );
        assert_eq!(stat(&Value::Null, &context, false), None);
        let portrait = stat(
            &json!({"fields": {
                "value": {"value_type": "data", "presentation_type": "text", "value": "rank_name"},
                "label": missing,
                "icon": {"value_type": "data", "presentation_type": "image", "value": "portrait"}
            }}),
            &context,
            true,
        )
        .unwrap();
        assert_eq!(portrait.label, Shown::Skeleton);
        assert!(matches!(
            portrait.value,
            Shown::Value(TextValue { ref text, icon: Some(FieldValue::Media { ref url, .. }) })
                if text == "Gold" && url == "https://media.example/p.png"
        ));
        let bare = stat(&json!({"fields": {"value": missing}}), &context, true).unwrap();
        assert_eq!(
            bare,
            Stat {
                value: Shown::Skeleton,
                label: Shown::Hidden
            }
        );
    }

    #[test]
    fn assets_merge_across_configs_newest_first() {
        let featured = json!({"configs": {"5": [{"application_id": "5", "resolved_assets": [
            {"key": "hero", "asset_id": "old", "updated_at": "2025-01-01T00:00:00+00:00"},
            {"key": "badge", "asset_id": "featured", "updated_at": "2025-01-01T00:00:00+00:00"}
        ]}], "6": [{"application_id": "6", "resolved_assets": [
            {"key": "hero", "asset_id": "other app", "updated_at": "2026-01-01T00:00:00+00:00"}
        ]}]}});
        let own = json!([
            {"application_id": "5", "resolved_assets": [
                {"key": "hero", "asset_id": "new", "updated_at": "2025-06-01T00:00:00+00:00"},
                {"key": "badge", "asset_id": "stale", "updated_at": "2024-01-01T00:00:00+00:00"}
            ]},
            {"application_id": "5", "resolved_assets": [
                {"key": "art", "asset_id": "second config", "updated_at": "2025-06-01T00:00:00+00:00"}
            ]}
        ]);
        let merged = merged_assets("5", [&featured, &own]);
        let id = |key: &str| {
            merged
                .iter()
                .find(|asset| asset["key"] == key)
                .map(|asset| asset["asset_id"].as_str().unwrap().to_owned())
        };
        assert_eq!(id("hero").as_deref(), Some("new"));
        assert_eq!(id("badge").as_deref(), Some("featured"));
        assert_eq!(id("art").as_deref(), Some("second config"));
        assert_eq!(merged.len(), 3);
    }

    #[test]
    fn the_progress_count_stays_on_one_12ch_line() {
        use gpui::Styled as _;
        let mut count = progress_count("1234567/9999999".to_owned(), 0.5, gpui::white());
        let style = count.style();
        assert_eq!(style.max_size.width, Some(gpui::px(84.).into()));
        assert_eq!(style.text.white_space, Some(gpui::WhiteSpace::Nowrap));
    }

    #[test]
    fn progress_clamps() {
        assert_eq!(progress_percent(Some(3.), Some(4.)), 75.);
        assert_eq!(progress_percent(Some(3.), Some(0.)), 0.);
        assert_eq!(progress_percent(Some(2.), None), 100.);
        assert_eq!(progress_percent(None, Some(4.)), 0.);
    }

    #[test]
    fn the_header_reads_the_record_and_never_the_id() {
        let record = json!({"id": "100000000000000005", "name": "Spidey", "icon": "abc"});
        assert_eq!(
            header("100000000000000005", Some(&record), 1.),
            Header {
                name: Some("Spidey".to_owned()),
                icon_url: Some(
                    "https://cdn.discordapp.com/app-icons/100000000000000005/abc.png?size=16&keep_aspect_ratio=false"
                        .to_owned()
                ),
            }
        );
        // `kr(16 * devicePixelRatio)`.
        assert!(
            header("100000000000000005", Some(&record), 1.25)
                .icon_url
                .unwrap()
                .contains("?size=20&")
        );
        // No record yet: the skeleton bar and the grey square.
        assert_eq!(header("100000000000000005", None, 1.), Header::default());
        // A record without an icon keeps the square.
        let bare = json!({"id": "100000000000000005", "name": "Spidey", "icon": null});
        assert_eq!(header("100000000000000005", Some(&bare), 1.).icon_url, None);
        // A featured app is known before its record arrives.
        assert_eq!(
            header("1346069614634864772", None, 1.).name.as_deref(),
            Some("Marvel Rivals")
        );
    }

    #[test]
    fn widget_config_answers_carry_the_application() {
        let per_app = json!([
            {"application_id": "5", "application": {"id": "5", "name": "Five", "icon": "h"}}
        ]);
        assert_eq!(config_application(&per_app, "5").unwrap()["name"], "Five");
        assert!(config_application(&per_app, "6").is_none());
        let wrapped = json!({"configs": [{"application": {"id": "5", "name": "Five"}}]});
        assert_eq!(config_application(&wrapped, "5").unwrap()["name"], "Five");
        let featured = json!({"applications": [{"id": "6", "name": "Six"}], "configs": {}});
        assert_eq!(config_application(&featured, "6").unwrap()["name"], "Six");
    }

    #[test]
    fn a_widget_title_never_falls_back_to_the_id() {
        use super::super::profile_editor::save::WidgetData;
        use super::super::profile_editor::widgets::widget_data_title;
        let unknown = WidgetData::Application {
            application_id: "100000000000000005".to_owned(),
        };
        assert_eq!(widget_data_title(&unknown).as_ref(), "");
        let featured = WidgetData::Application {
            application_id: "1346069614634864772".to_owned(),
        };
        assert_eq!(widget_data_title(&featured).as_ref(), "Marvel Rivals");
    }

    #[test]
    fn the_widget_menu_offers_the_game_profile_before_the_report() {
        use super::super::context_menu::{Act, Entry, profile_widget_items};
        let acts = |items: Vec<Entry>| -> Vec<Act> {
            items
                .into_iter()
                .filter_map(|entry| match entry {
                    Entry::Row(row) => Some(row.act),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            acts(profile_widget_items(true)),
            [Act::ViewGameProfile, Act::ReportWidget]
        );
        assert_eq!(acts(profile_widget_items(false)), [Act::ReportWidget]);
    }
}

#[cfg(all(test, feature = "capture"))]
mod root_tests {
    use super::{CONFIG_PREFIX, Root};
    use crate::net::{Request, Update, request_channel};
    use dc_state::Id;
    use gpui::{AppContext, Entity, VisualTestContext};
    use serde_json::json;

    const USER: Id = 8;
    const APP: &str = "100000000000000005";

    fn root(
        cx: &mut gpui::TestAppContext,
    ) -> (Entity<Root>, crate::net::RequestQueue, &mut VisualTestContext) {
        let (requests, queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let cx = cx.add_empty_window();
        let root = cx.update(|_, cx| cx.new(|cx| Root::new(requests, updates, cx)));
        root.update(cx, |root, _| {
            root.fetched.insert(
                format!("profile:{USER}"),
                json!({"user": {"id": USER.to_string(), "username": "someone"},
                       "widgets": [{"id": "1", "data": {"type": "application", "application_id": APP}}]}),
            );
        });
        (root, queue, cx)
    }

    fn routes(queue: &mut crate::net::RequestQueue) -> Vec<String> {
        std::iter::from_fn(|| queue.try_recv())
            .filter_map(|request| match request {
                Request::Fetch { route, .. } => Some(route),
                _ => None,
            })
            .collect()
    }

    #[gpui::test]
    fn an_application_widget_asks_for_its_record(cx: &mut gpui::TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        root.update(cx, |root, _| root.request_profile_cards(USER));
        let routes = routes(&mut queue);
        assert!(
            routes
                .iter()
                .any(|route| route == &format!("/applications/public?application_ids={APP}")),
            "{routes:?}"
        );
        // Until an answer names it, the header has no name: the skeleton, not the id.
        root.update(cx, |root, _| assert_eq!(root.app_widget_header(APP).name, None));
    }

    #[gpui::test]
    fn the_header_takes_the_name_from_the_config_then_the_record(cx: &mut gpui::TestAppContext) {
        let (root, _queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.request_profile_cards(USER);
            root.app_widget_fetched(
                format!("{CONFIG_PREFIX}{APP}"),
                json!([{"application_id": APP, "application": {"id": APP, "name": "From config"}}]),
                cx,
            );
            assert_eq!(root.app_widget_header(APP).name.as_deref(), Some("From config"));
            root.update(
                Update::Fetched {
                    key: format!("presence-app:{APP}"),
                    body: json!([{"id": APP, "name": "From record", "icon": "abc"}]),
                },
                cx,
            );
            let header = root.app_widget_header(APP);
            assert_eq!(header.name.as_deref(), Some("From record"));
            // The icon is asked for once the record names it.
            assert!(root.requested.contains(&header.icon_url.unwrap()));
        });
    }

    #[gpui::test]
    fn a_record_from_a_batched_lookup_also_asks_for_the_header_icon(
        cx: &mut gpui::TestAppContext,
    ) {
        let (root, mut queue, cx) = root(cx);
        // An activity's lookup of the same application is already out when the profile opens.
        root.update(cx, |root, _| {
            root.request_presence_apps_batch(&[APP.to_owned()]);
            root.request_profile_cards(USER);
        });
        let batch = std::iter::from_fn(|| queue.try_recv())
            .find_map(|request| match request {
                Request::Fetch { key, .. } if key.starts_with("presence-app-batch:") => Some(key),
                _ => None,
            })
            .expect("the batched lookup");
        root.update(cx, |root, cx| {
            root.update(
                Update::Fetched {
                    key: batch,
                    body: json!([{"id": APP, "name": "Batched", "icon": "def"}]),
                },
                cx,
            );
            let header = root.app_widget_header(APP);
            assert_eq!(header.name.as_deref(), Some("Batched"));
            assert!(root.requested.contains(&header.icon_url.unwrap()));
        });
    }
    fn config(surfaces: serde_json::Value) -> serde_json::Value {
        json!([{"application_id": APP, "surfaces": surfaces}])
    }

    /// The cards the full profile's Board draws for `USER`.
    fn board_cards(root: &Entity<Root>, cx: &mut VisualTestContext) -> usize {
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                let widgets = crate::ui::profile_editor::save::parse_widgets(
                    &root.fetched[&format!("profile:{USER}")],
                );
                let palette = root.profile_palette(USER, None, false);
                root.board_widget_cards(USER, false, widgets, &palette, window, cx)
                    .len()
            })
        })
    }

    #[gpui::test]
    fn a_card_needs_both_surfaces_but_not_the_identity(cx: &mut gpui::TestAppContext) {
        let (root, _queue, cx) = root(cx);
        // No config yet: no card, not a stand-in.
        assert_eq!(board_cards(&root, cx), 0);
        root.update(cx, |root, cx| {
            root.app_widget_fetched(
                format!("{CONFIG_PREFIX}{APP}"),
                config(json!({
                    "widget_top": {"layout": "widget_top_contained", "components": {}}
                })),
                cx,
            );
        });
        assert_eq!(board_cards(&root, cx), 0);
        root.update(cx, |root, cx| {
            root.app_widget_fetched(
                format!("{CONFIG_PREFIX}{APP}"),
                config(json!({
                    "widget_top": {"layout": "widget_top_contained", "components": {}},
                    "widget_bottom": {"layout": "widget_bottom_stats", "components": {}}
                })),
                cx,
            );
        });
        // Both surfaces and still no identity: the card, its fields as skeletons.
        assert_eq!(board_cards(&root, cx), 1);
    }

    #[gpui::test]
    fn the_header_links_the_game_once_its_record_arrives(cx: &mut gpui::TestAppContext) {
        let (root, mut queue, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.request_profile_cards(USER);
            root.update(
                Update::Fetched {
                    key: format!("presence-app:{APP}"),
                    body: json!([{"id": APP, "name": "A game", "type": 5}]),
                },
                cx,
            );
            assert_eq!(root.app_widget_game(APP), None);
        });
        let games = std::iter::from_fn(|| queue.try_recv())
            .find_map(|request| match request {
                Request::Fetch { key, route } if key.starts_with("game-profile-batch:") => {
                    assert_eq!(route, format!("/games?game_ids={APP}"));
                    Some(key)
                }
                _ => None,
            })
            .expect("the game lookup");
        root.update(cx, |root, cx| {
            root.update(
                Update::Fetched {
                    key: games,
                    body: json!([{"id": APP, "name": "A game"}]),
                },
                cx,
            );
            assert_eq!(root.app_widget_game(APP).as_deref(), Some(APP));
            // The card's menu finds the game from the widget.
            assert_eq!(root.profile_widget_game(USER, 1).as_deref(), Some(APP));
            assert_eq!(root.profile_widget_game(USER, 2), None);
        });
    }
}
