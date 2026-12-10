//! The keyboard layouts xkeyboard-config describes in its registry, by the names people know
//! them by, and the shortcuts Kestrel offers to switch between them.

use roxmltree::{Document, Node, ParsingOptions};

/// Where xkeyboard-config describes its layouts.
const REGISTRY: &str = "/usr/share/X11/xkb/rules/evdev.xml";

/// The keyboard options that switch layouts, and the keys they take.
pub const SWITCHES: [(&str, &str); 3] = [
    ("grp:win_space_toggle", "Super + Space"),
    ("grp:alt_shift_toggle", "Alt + Shift"),
    ("grp:ctrl_shift_toggle", "Ctrl + Shift"),
];

/// A layout, or a variant of one.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// Its name in keyboard settings: "us", or "ru(phonetic)" for a variant.
    pub id: String,
    /// As people read it: "Russian (phonetic)".
    pub description: String,
    /// Its short name: "RU".
    pub brief: String,
}

/// Every layout and variant in the registry, in its order; none if it cannot be read.
pub fn all() -> Vec<Layout> {
    parse(&std::fs::read_to_string(REGISTRY).unwrap_or_default())
}

/// The layouts with these ids, in their order. One the registry lacks goes by its id.
pub fn find<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<Layout> {
    let known = all();
    ids.into_iter()
        .map(|id| {
            known
                .iter()
                .find(|layout| layout.id == id)
                .cloned()
                .unwrap_or_else(|| Layout {
                    id: id.to_owned(),
                    description: id.to_owned(),
                    brief: id.split('(').next().unwrap_or(id).to_uppercase(),
                })
        })
        .collect()
}

/// The shortcut that switches layouts among keyboard options, if one of `SWITCHES` is there.
pub fn switch<'a>(
    options: impl IntoIterator<Item = &'a str>,
) -> Option<(&'static str, &'static str)> {
    let options: Vec<&str> = options.into_iter().collect();
    SWITCHES
        .into_iter()
        .find(|(option, _)| options.contains(option))
}

fn parse(registry: &str) -> Vec<Layout> {
    // The registry names its DTD, which is not read.
    let options = ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    let Ok(registry) = Document::parse_with_options(registry, options) else {
        return Vec::new();
    };
    let mut layouts = Vec::new();
    for layout in registry
        .descendants()
        .filter(|node| node.has_tag_name("layout"))
    {
        let Some(name) = field(layout, "name") else {
            continue;
        };
        let brief = field(layout, "shortDescription").unwrap_or(name);
        layouts.push(Layout {
            id: name.to_owned(),
            description: field(layout, "description").unwrap_or(name).to_owned(),
            brief: brief.to_uppercase(),
        });
        let variants = layout
            .descendants()
            .filter(|node| node.has_tag_name("variant"));
        for variant in variants {
            let Some(variant_name) = field(variant, "name") else {
                continue;
            };
            layouts.push(Layout {
                id: format!("{name}({variant_name})"),
                description: field(variant, "description")
                    .unwrap_or(variant_name)
                    .to_owned(),
                // A variant goes by its layout's short name, unless it has its own.
                brief: field(variant, "shortDescription")
                    .unwrap_or(brief)
                    .to_uppercase(),
            });
        }
    }
    layouts
}

/// A field of a layout's or variant's own description.
fn field<'a>(entry: Node<'a, 'a>, tag: &str) -> Option<&'a str> {
    let child =
        |node: Node<'a, 'a>, tag: &str| node.children().find(|child| child.has_tag_name(tag));
    child(child(entry, "configItem")?, tag)?.text()
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTRY: &str = "<xkbConfigRegistry><layoutList>\
        <layout><configItem><name>us</name><shortDescription>en</shortDescription>\
        <description>English (US)</description></configItem>\
        <variantList><variant><configItem><name>intl</name>\
        <description>English (US, intl.)</description></configItem></variant></variantList>\
        </layout>\
        <layout><configItem><name>ru</name><shortDescription>ru</shortDescription>\
        <description>Russian</description></configItem>\
        <variantList><variant><configItem><name>us</name><shortDescription>xx</shortDescription>\
        <description>Russian (US)</description></configItem></variant></variantList></layout>\
        </layoutList></xkbConfigRegistry>";

    fn layout(id: &str, description: &str, brief: &str) -> Layout {
        Layout {
            id: id.into(),
            description: description.into(),
            brief: brief.into(),
        }
    }

    #[test]
    fn variants_follow_their_layout_and_go_by_its_short_name_unless_they_have_one() {
        assert_eq!(
            parse(REGISTRY),
            [
                layout("us", "English (US)", "EN"),
                layout("us(intl)", "English (US, intl.)", "EN"),
                layout("ru", "Russian", "RU"),
                layout("ru(us)", "Russian (US)", "XX"),
            ]
        );
    }

    #[test]
    fn the_switch_is_found_among_other_options() {
        assert_eq!(
            switch(["caps:none", "grp:alt_shift_toggle"]),
            Some(("grp:alt_shift_toggle", "Alt + Shift"))
        );
        assert_eq!(switch(["caps:none"]), None);
    }
}
