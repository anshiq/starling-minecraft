//! The command tree (`ClientboundCommandsPacket`): its nodes, the 26.4 argument types and their
//! parser properties, and server-supplied suggestions.
use crate::{
    Result,
    buf::{Codec, List, Opt, Reader, Str, TrustedComponent, VarInt},
    packet,
};
use sunrise_core::{nbt::Tag, vanilla_bytes::Writer};

packet!(
    /// One `ClientboundCommandSuggestionsPacket.Entry`: suggestion text and optional tooltip.
    CommandSuggestion { text: String => Str, tooltip: Option<Tag> => Opt<TrustedComponent> }
);
packet!(
    /// `ClientboundCommandSuggestionsPacket.STREAM_CODEC`.
    CommandSuggestions {
        id: i32 => VarInt,
        start: i32 => VarInt,
        length: i32 => VarInt,
        suggestions: Vec<CommandSuggestion> => List<CommandSuggestion>,
    }
);

/// One entry of ClientboundCommandsPacket: a literal or an argument node.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandNode {
    /// 0 root, 1 literal, 2 argument.
    pub kind: u8,
    pub executable: bool,
    pub restricted: bool,
    pub children: Vec<i32>,
    pub redirect: Option<i32>,
    pub name: String,
    /// Argument parser registry id and its property bytes.
    pub parser: Option<(i32, Vec<u8>)>,
    /// The node's suggestion provider (`ArgumentNodeStubWithSuggestion`).
    pub suggestions: Option<NodeSuggestions>,
}

/// A `SerializableCustomSuggestion`: a type of the `minecraft:command_suggestion_type` registry
/// and its fields. Before 26.4 the node carried only the provider's name.
#[derive(Clone, Debug, PartialEq)]
pub enum NodeSuggestions {
    /// A provider without fields by name (`minecraft:ask_server`, `minecraft:available_sounds`, ...).
    Provider(String),
    /// `minecraft:literal` (`SuggestLiteralString`): fixed strings, e.g. `/tick rate`'s.
    Literal(Vec<String>),
}
impl NodeSuggestions {
    pub const ASK_SERVER: &str = "minecraft:ask_server";
    pub fn ask_server() -> Self {
        Self::Provider(Self::ASK_SERVER.to_owned())
    }
    /// The provider's name in the `minecraft:command_suggestion_type` registry.
    pub fn name(&self) -> &str {
        match self {
            Self::Provider(name) => name,
            Self::Literal(_) => "minecraft:literal",
        }
    }
    /// `SerializableSuggestionTypes.STREAM_CODEC`.
    fn read(r: &mut Reader) -> Result<Self> {
        let id = r.varint()?;
        match usize::try_from(id)
            .ok()
            .and_then(|i| SUGGESTION_TYPES.get(i))
        {
            Some(&"minecraft:literal") => {
                let n = r.count(r.remaining())?;
                let values = (0..n).map(|_| r.string(32767)).collect::<Result<_>>()?;
                Ok(Self::Literal(values))
            }
            Some(name) => Ok(Self::Provider((*name).to_owned())),
            None => Err(crate::Error::new("Unknown command suggestion type")),
        }
    }
    /// `SerializableSuggestionTypes.STREAM_CODEC`. A provider the registry lacks asks the server.
    fn write(&self, w: &mut Writer) {
        let id = SUGGESTION_TYPES
            .iter()
            .position(|t| *t == self.name())
            .unwrap_or(0);
        w.varint(id as i32);
        if let Self::Literal(values) = self {
            w.varint(values.len() as i32);
            values.iter().for_each(|v| w.string(v));
        }
    }
}

/// The `minecraft:command_suggestion_type` registry of 26.4 in id order
/// (`SerializableSuggestionTypes.bootstrap`).
pub const SUGGESTION_TYPES: &[&str] = &[
    "minecraft:ask_server",
    "minecraft:available_sounds",
    "minecraft:summonable_entities",
    "minecraft:post_effects",
    "minecraft:literal",
];
/// The `minecraft:command_argument_type` registry of 26.4 in id order
/// (`SerializableArgumentTypes.bootstrap`).
pub const ARGUMENT_TYPES: &[&str] = &[
    "minecraft:angle",
    "minecraft:block_pos",
    "minecraft:block_predicate",
    "minecraft:block_state",
    "minecraft:bool",
    "minecraft:column_pos",
    "minecraft:component",
    "minecraft:context_float_provider",
    "minecraft:context_int_provider",
    "minecraft:dialog",
    "minecraft:dimension",
    "minecraft:double",
    "minecraft:entity",
    "minecraft:entity_anchor",
    "minecraft:feature",
    "minecraft:float",
    "minecraft:float_range",
    "minecraft:function",
    "minecraft:game_profile",
    "minecraft:gamemode",
    "minecraft:greedy_string",
    "minecraft:heightmap",
    "minecraft:hex_color",
    "minecraft:int_range",
    "minecraft:integer",
    "minecraft:item_predicate",
    "minecraft:item_slot",
    "minecraft:item_slots",
    "minecraft:item_stack",
    "minecraft:long",
    "minecraft:loot_modifier",
    "minecraft:loot_predicate",
    "minecraft:loot_table",
    "minecraft:message",
    "minecraft:nbt_compound_tag",
    "minecraft:nbt_path",
    "minecraft:nbt_tag",
    "minecraft:objective",
    "minecraft:objective_criteria",
    "minecraft:operation",
    "minecraft:particle",
    "minecraft:pattern",
    "minecraft:quoted_string",
    "minecraft:resource",
    "minecraft:resource_location",
    "minecraft:resource_or_tag",
    "minecraft:resource_selector",
    "minecraft:rotation",
    "minecraft:score_holder",
    "minecraft:scoreboard_slot",
    "minecraft:slot_source",
    "minecraft:style",
    "minecraft:swing_animation",
    "minecraft:swizzle",
    "minecraft:team",
    "minecraft:team_color",
    "minecraft:template_mirror",
    "minecraft:template_rotation",
    "minecraft:time",
    "minecraft:uuid",
    "minecraft:vec2",
    "minecraft:vec3",
    "minecraft:word",
];

/// The properties of an argument parser (`SerializableArgument.Type.streamCodec`) as
/// one of the 26.4 parsers decoded from the network.
#[derive(Clone, Debug, PartialEq)]
pub enum ArgumentProperties {
    None,
    Integer {
        min: Option<i32>,
        max: Option<i32>,
    },
    Long {
        min: Option<i64>,
        max: Option<i64>,
    },
    Float {
        min: Option<f32>,
        max: Option<f32>,
    },
    Double {
        min: Option<f64>,
        max: Option<f64>,
    },
    Entity {
        single: bool,
        players_only: bool,
    },
    ScoreHolder {
        multiple: bool,
    },
    Time {
        min: Option<i32>,
        max: Option<i32>,
    },
    /// ValidatableArgument.codecWithValidation carries a context_key_set registry id.
    Context(i32),
    /// The resource arguments' registry.
    Registry(String),
    Vec2 {
        center_correct: bool,
    },
    Vec3 {
        center_correct: bool,
    },
    /// `ByteBufCodecs.PATTERN` followed by an optional trusted text component.
    Pattern {
        pattern: String,
        error_message: Option<Tag>,
    },
}

impl ArgumentProperties {
    pub fn uses_context(name: &str) -> bool {
        matches!(
            name,
            "minecraft:context_float_provider"
                | "minecraft:context_int_provider"
                | "minecraft:loot_modifier"
                | "minecraft:loot_predicate"
                | "minecraft:loot_table"
                | "minecraft:slot_source"
        )
    }

    /// `SerializableArgument.Type.streamCodec` for parser `id`.
    pub fn read(r: &mut Reader, id: i32) -> Result<Self> {
        let name = Self::name(id)?;
        let flagged = |r: &mut Reader| -> Result<(bool, bool)> {
            let f = r.u8()?;
            Ok((f & 1 != 0, f & 2 != 0))
        };
        Ok(match name {
            "minecraft:integer" => {
                let (min, max) = flagged(r)?;
                let min = if min { Some(r.i32()?) } else { None };
                let max = if max { Some(r.i32()?) } else { None };
                Self::Integer { min, max }
            }
            "minecraft:long" => {
                let (min, max) = flagged(r)?;
                let min = if min { Some(r.i64()?) } else { None };
                let max = if max { Some(r.i64()?) } else { None };
                Self::Long { min, max }
            }
            "minecraft:float" => {
                let (min, max) = flagged(r)?;
                let min = if min { Some(r.f32()?) } else { None };
                let max = if max { Some(r.f32()?) } else { None };
                Self::Float { min, max }
            }
            "minecraft:double" => {
                let (min, max) = flagged(r)?;
                let min = if min { Some(r.f64()?) } else { None };
                let max = if max { Some(r.f64()?) } else { None };
                Self::Double { min, max }
            }
            "minecraft:entity" => {
                let f = r.u8()?;
                Self::Entity {
                    single: f & 1 != 0,
                    players_only: f & 2 != 0,
                }
            }
            "minecraft:score_holder" => Self::ScoreHolder {
                multiple: r.bool()?,
            },
            "minecraft:time" => {
                let (min, max) = flagged(r)?;
                let min = if min { Some(r.i32()?) } else { None };
                let max = if max { Some(r.i32()?) } else { None };
                Self::Time { min, max }
            }
            "minecraft:resource" | "minecraft:resource_or_tag" | "minecraft:resource_selector" => {
                Self::Registry(r.string(32767)?)
            }
            "minecraft:vec2" => Self::Vec2 {
                center_correct: r.bool()?,
            },
            "minecraft:vec3" => Self::Vec3 {
                center_correct: r.bool()?,
            },
            "minecraft:pattern" => Self::Pattern {
                pattern: r.string(32767)?,
                error_message: if r.bool()? { Some(r.nbt()?) } else { None },
            },
            name if Self::uses_context(name) => Self::Context(r.varint()?),
            _ => Self::None,
        })
    }
    /// Decodes a node's raw `parser` bytes.
    pub fn decode(id: i32, bytes: &[u8]) -> Result<Self> {
        Self::read(&mut Reader::new(bytes), id)
    }
    fn name(id: i32) -> Result<&'static str> {
        usize::try_from(id)
            .ok()
            .and_then(|i| ARGUMENT_TYPES.get(i))
            .copied()
            .ok_or_else(|| crate::Error::new(format!("unknown argument type {id}")))
    }
}

/// `minecraft:word`, the parser an argument node without one is written with.
const WORD: i32 = 62;

/// Whether following `edges` from any node never comes back to it. An index
/// outside the nodes leads nowhere (the dispatcher drops it).
fn acyclic(nodes: &[CommandNode], edges: impl Fn(&CommandNode) -> &[i32]) -> bool {
    const NEW: u8 = 0;
    const ON_PATH: u8 = 1;
    const DONE: u8 = 2;
    let mut state = vec![NEW; nodes.len()];
    // Depth first without recursion: a node and how many of its edges are followed.
    let mut path: Vec<(usize, usize)> = Vec::new();
    for start in 0..nodes.len() {
        if state[start] != NEW {
            continue;
        }
        state[start] = ON_PATH;
        path.push((start, 0));
        while let Some(&(node, followed)) = path.last() {
            let Some(&edge) = edges(&nodes[node]).get(followed) else {
                state[node] = DONE;
                path.pop();
                continue;
            };
            if let Some(top) = path.last_mut() {
                top.1 += 1;
            }
            let Some(next) = usize::try_from(edge).ok().filter(|&e| e < nodes.len()) else {
                continue;
            };
            match state[next] {
                ON_PATH => return false,
                NEW => {
                    state[next] = ON_PATH;
                    path.push((next, 0));
                }
                _ => {}
            }
        }
    }
    true
}

/// The command tree: nodes and the index of the root.
#[derive(Clone, Debug, PartialEq)]
pub struct Commands {
    pub nodes: Vec<CommandNode>,
    pub root: i32,
}
impl Codec<Commands> for Commands {
    fn read(r: &mut Reader) -> Result<Self> {
        let n = r.count(r.remaining())?;
        let mut nodes = Vec::with_capacity(n.min(4096));
        for _ in 0..n {
            let flags = r.u8()?;
            let count = r.count(r.remaining())?;
            let children = (0..count).map(|_| r.varint()).collect::<Result<_>>()?;
            let redirect = if flags & 8 != 0 {
                Some(r.varint()?)
            } else {
                None
            };
            let kind = flags & 3;
            let (mut name, mut parser, mut suggestions) = (String::new(), None, None);
            if kind >= 1 {
                name = r.string(32767)?;
            }
            if kind == 2 {
                let id = r.varint()?;
                let start = r.position();
                ArgumentProperties::read(r, id)?;
                parser = Some((id, r.since(start).to_vec()));
                if flags & 16 != 0 {
                    suggestions = Some(NodeSuggestions::read(r)?);
                }
            }
            nodes.push(CommandNode {
                kind,
                executable: flags & 4 != 0,
                restricted: flags & 32 != 0,
                children,
                redirect,
                name,
                parser,
                suggestions,
            });
        }
        // ClientboundCommandsPacket.validateEntries: every node's redirect builds
        // first (canBuild), then its children (canResolve). A cycle in either never
        // does, and walking it would recurse without end.
        if !acyclic(&nodes, |n| n.redirect.as_slice()) || !acyclic(&nodes, |n| &n.children) {
            return Err(crate::Error::new("Server sent an impossible command tree"));
        }
        // The root index must name a root node of the tree; a missing, out-of-range or
        // non-root entry is an impossible tree, never index 0 in its place.
        let root = r.varint()?;
        let names_root = usize::try_from(root)
            .ok()
            .and_then(|root| nodes.get(root))
            .is_some_and(|node| node.kind == 0);
        if !names_root {
            return Err(crate::Error::new("Server sent an impossible command tree"));
        }
        Ok(Self { nodes, root })
    }
    fn write(v: &Self, w: &mut Writer) {
        w.varint(v.nodes.len() as i32);
        for n in &v.nodes {
            let mut flags = n.kind & 3;
            if n.executable {
                flags |= 4;
            }
            if n.redirect.is_some() {
                flags |= 8;
            }
            if n.suggestions.is_some() {
                flags |= 16;
            }
            if n.restricted {
                flags |= 32;
            }
            w.u8(flags);
            w.varint(n.children.len() as i32);
            n.children.iter().for_each(|c| w.varint(*c));
            if let Some(r) = n.redirect {
                w.varint(r);
            }
            if n.kind >= 1 {
                w.string(&n.name);
            }
            if n.kind == 2 {
                let (id, props) = n.parser.clone().unwrap_or((WORD, Vec::new()));
                w.varint(id);
                w.bytes(&props);
                if let Some(s) = &n.suggestions {
                    s.write(w);
                }
            }
        }
        w.varint(v.root);
    }
}

// Generated retained-allocation traversals; regenerate with protocol-retained-gen.
impl crate::retained::OwnedHeap for CommandNode {
    fn owned_heap_bytes(&self) -> usize {
        let Self {
            kind,
            executable,
            restricted,
            children,
            redirect,
            name,
            parser,
            suggestions,
        } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(kind))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(executable))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(restricted))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(children))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(redirect))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(name))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(parser))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(suggestions))
    }
}
impl crate::retained::OwnedHeap for NodeSuggestions {
    fn owned_heap_bytes(&self) -> usize {
        match self {
            Self::Provider(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Literal(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
        }
    }
}
impl crate::retained::OwnedHeap for ArgumentProperties {
    fn owned_heap_bytes(&self) -> usize {
        match self {
            Self::None => 0usize,
            Self::Integer { min, max } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(min))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(max)),
            Self::Long { min, max } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(min))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(max)),
            Self::Float { min, max } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(min))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(max)),
            Self::Double { min, max } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(min))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(max)),
            Self::Entity {
                single,
                players_only,
            } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(single))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(players_only)),
            Self::ScoreHolder { multiple } => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(multiple))
            }
            Self::Time { min, max } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(min))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(max)),
            Self::Context(_) => 0,
            Self::Registry(field_0) => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(field_0))
            }
            Self::Vec2 { center_correct } | Self::Vec3 { center_correct } => {
                0usize.saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(center_correct))
            }
            Self::Pattern {
                pattern,
                error_message,
            } => 0usize
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(pattern))
                .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(error_message)),
        }
    }
}
impl crate::retained::OwnedHeap for Commands {
    fn owned_heap_bytes(&self) -> usize {
        let Self { nodes, root } = self;
        0usize
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(nodes))
            .saturating_add(crate::retained::OwnedHeap::owned_heap_bytes(root))
    }
}
// End generated retained traversals.

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> i32 {
        ARGUMENT_TYPES.iter().position(|&n| n == name).unwrap() as i32
    }

    fn string_bytes(name: &str) -> Vec<u8> {
        std::iter::once(name.len() as u8)
            .chain(name.bytes())
            .collect()
    }

    /// Property fixtures from the 26.4 `STREAM_CODEC` declarations, independent of the reader.
    fn property_fixtures() -> Vec<(i32, Vec<u8>, ArgumentProperties)> {
        vec![
            (
                id("minecraft:context_float_provider"),
                vec![7],
                ArgumentProperties::Context(7),
            ),
            (
                id("minecraft:integer"),
                vec![3, 0, 0, 0, 1, 0, 0, 0, 9],
                ArgumentProperties::Integer {
                    min: Some(1),
                    max: Some(9),
                },
            ),
            (
                id("minecraft:long"),
                vec![2, 0, 0, 0, 0, 0, 0, 0, 10],
                ArgumentProperties::Long {
                    min: None,
                    max: Some(10),
                },
            ),
            (
                id("minecraft:float"),
                vec![3, 63, 0, 0, 0, 64, 32, 0, 0],
                ArgumentProperties::Float {
                    min: Some(0.5),
                    max: Some(2.5),
                },
            ),
            (
                id("minecraft:double"),
                vec![1, 191, 244, 0, 0, 0, 0, 0, 0],
                ArgumentProperties::Double {
                    min: Some(-1.25),
                    max: None,
                },
            ),
            (
                id("minecraft:entity"),
                vec![3],
                ArgumentProperties::Entity {
                    single: true,
                    players_only: true,
                },
            ),
            (
                id("minecraft:score_holder"),
                vec![1],
                ArgumentProperties::ScoreHolder { multiple: true },
            ),
            (
                id("minecraft:time"),
                vec![3, 255, 255, 255, 253, 0, 0, 0, 8],
                ArgumentProperties::Time {
                    min: Some(-3),
                    max: Some(8),
                },
            ),
            (
                id("minecraft:resource"),
                string_bytes("minecraft:item"),
                ArgumentProperties::Registry("minecraft:item".into()),
            ),
            (
                id("minecraft:resource_or_tag"),
                string_bytes("minecraft:block"),
                ArgumentProperties::Registry("minecraft:block".into()),
            ),
            (
                id("minecraft:resource_selector"),
                string_bytes("minecraft:entity_type"),
                ArgumentProperties::Registry("minecraft:entity_type".into()),
            ),
            (
                id("minecraft:vec2"),
                vec![0],
                ArgumentProperties::Vec2 {
                    center_correct: false,
                },
            ),
            (
                id("minecraft:vec3"),
                vec![1],
                ArgumentProperties::Vec3 {
                    center_correct: true,
                },
            ),
            (
                id("minecraft:pattern"),
                vec![2, b'a', b'+', 1, 8, 0, 1, b'x'],
                ArgumentProperties::Pattern {
                    pattern: "a+".into(),
                    error_message: Some(Tag::String("x".into())),
                },
            ),
        ]
    }

    #[test]
    fn argument_properties_match_26_4_vanilla_layouts() {
        for (id, bytes, expected) in property_fixtures() {
            let mut r = Reader::new(&bytes);
            assert_eq!(ArgumentProperties::read(&mut r, id), Ok(expected));
            assert_eq!(r.remaining(), 0, "{}", ARGUMENT_TYPES[id as usize]);
        }

        // A whole tree with every parser and a suggestion after each one: a property reader
        // that consumes too few or too many bytes shifts the next node and cannot reach the root.
        let mut w = Writer::new();
        w.varint(ARGUMENT_TYPES.len() as i32 + 1);
        w.u8(0);
        w.varint(ARGUMENT_TYPES.len() as i32);
        for child in 1..=ARGUMENT_TYPES.len() as i32 {
            w.varint(child);
        }
        for parser in 0..ARGUMENT_TYPES.len() as i32 {
            let properties = property_fixtures()
                .into_iter()
                .find(|(id, _, _)| *id == parser)
                .map_or_else(
                    || match ARGUMENT_TYPES[parser as usize] {
                        "minecraft:context_int_provider"
                        | "minecraft:loot_modifier"
                        | "minecraft:loot_predicate"
                        | "minecraft:loot_table"
                        | "minecraft:slot_source" => vec![4],
                        _ => Vec::new(),
                    },
                    |(_, bytes, _)| bytes,
                );
            w.u8(2 | 4 | 16);
            w.varint(0);
            w.string("value");
            w.varint(parser);
            w.bytes(&properties);
            w.varint(0); // minecraft:ask_server
        }
        w.varint(0);
        let tree = Commands::read(&mut Reader::new(&w.data)).unwrap();
        assert_eq!(tree.nodes.len(), ARGUMENT_TYPES.len() + 1);
        assert_eq!(tree.root, 0);
        assert!(
            tree.nodes[1..]
                .iter()
                .all(|node| node.suggestions == Some(NodeSuggestions::ask_server()))
        );
    }

    /// 26.4's nodes carry `SerializableSuggestionTypes.STREAM_CODEC`: a `command_suggestion_type`
    /// id (registries report: available_sounds 1, literal 4) and the type's fields.
    #[test]
    fn suggestions_are_registry_ids_with_their_fields() {
        let node = |w: &mut Writer, suggestion: &[u8]| {
            w.u8(2 | 16);
            w.varint(0);
            w.string("a");
            w.varint(id("minecraft:bool"));
            w.bytes(suggestion);
        };
        let tree = |suggestion: &[u8]| {
            let mut w = Writer::new();
            w.varint(2);
            w.u8(0);
            w.varint(1);
            w.varint(1);
            node(&mut w, suggestion);
            w.varint(0);
            w.data
        };
        let mut literal = Writer::new();
        literal.varint(4);
        literal.varint(2);
        literal.string("1s");
        literal.string("3s");
        for (wire, expected) in [
            (
                vec![1],
                NodeSuggestions::Provider("minecraft:available_sounds".into()),
            ),
            (
                literal.data.clone(),
                NodeSuggestions::Literal(vec!["1s".into(), "3s".into()]),
            ),
        ] {
            let bytes = tree(&wire);
            let read = Commands::read(&mut Reader::new(&bytes)).unwrap();
            assert_eq!(read.nodes[1].suggestions, Some(expected));
            let mut w = Writer::new();
            Commands::write(&read, &mut w);
            assert_eq!(w.data, bytes);
        }
    }
}
