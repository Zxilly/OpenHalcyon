"""Independent Solo Rise declarations from c65272bb and Windows 102405."""

# The reference covers the base shops and all camp markers. The river
# shops and dragons appear after the end of that recording.
RISE_BASE_SHOPS = {6530, 6531}
RISE_RIVER_SHOPS = {6532, 6533}
RISE_MARKER_SKIN = 0x3DF641A9
RISE_STATIC_ACTORS = {
    **{a: (329, 0xB53588B5) for a in RISE_BASE_SHOPS},
    **{a: (330, 0xC10B41DA) for a in RISE_RIVER_SHOPS},
    6566: (351, RISE_MARKER_SKIN),
    6567: (352, RISE_MARKER_SKIN),
    **{
        a: (350 if a in {6584, 6585, 6588, 6589} else 349, RISE_MARKER_SKIN)
        for a in range(6580, 6592)
    },
}
RISE_RIVER_OPEN_S = 240
NEUTRAL_DRAGON_SPAWN_S = {331: 540, 332: 900}
DRAGON_TEMPLATES = {*NEUTRAL_DRAGON_SPAWN_S, 333}
JUNGLE_MINION_SKIN = 0x4DD5B7D0


def spawn_problem(actor, template, skin):
    expected = RISE_STATIC_ACTORS.get(actor)
    if expected is not None and (template, skin) != expected:
        return f"template {template} skin {skin:#010x}, expected {expected[0]} skin {expected[1]:#010x}"
    if template in DRAGON_TEMPLATES and skin != JUNGLE_MINION_SKIN:
        return (
            f"dragon {template} skin {skin:#010x}, expected {JUNGLE_MINION_SKIN:#010x}"
        )
    return None
