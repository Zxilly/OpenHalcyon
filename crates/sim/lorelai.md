# Lorelai on the hosted battlefield

The data pack names hero template 409, Fish Food 410 and Splashdown 411. Her
ARAL seat sent six A and five B point requests and one C request targeting another
allied hero. The game returns cast confirmation after release. The simulator
also uses the same resource and cooldown checks for a bot. It can shield a
wounded teammate and place pools around a visible opponent.

Fish Food stuns on impact and leaves a damaging pool. Splashdown speeds movement
for allies and slows enemies while inside. Waterwall clears movement impairments,
absorbs incoming damage and drops a pool at the recipient's later position.
Standing in one's own active pool consumes it on the next cast. The public hero
description gives an eight-second lifetime for the pools; the 3.9 balance notes
supply later Fish Food range, energy and 0.7-second delay, and change its
empowered effect to a longer stun. The same notes supply Splashdown energy and
Waterwall energy, barrier strengths and six-second empowered duration.
[Hero description](https://www.vainglorygame.com/heroes/lorelai/) · [Published 3.9 changes](https://www.vainglorygame.com/news/update-3-9-hero-item-balance-changes/)

The native ARAL implementation reads the 4.13 rank variables for damage, stun,
movement and shielding. In ARAL 04 all six Fish Food casts cost 70 energy at
rank two. The pool arms after a 0.8-second warning. A snap deals 75 base
damage and stuns, then the pool deals one fifth of 95 per second immediately
and at 0.2-second intervals. The four lane units at #70700–70733 each take
37.5 and 9.5. Units entering later receive only the periodic damage.

Splashdown applies its ally speed and enemy slow to heroes and lane units
at 0.1-second intervals. Each application lasts 0.2 seconds. Standing inside
an active pool gives the caster a crystal bonus on the same schedule. The
level-seven caster in #33983–34191 gains 70 twice and loses it twice. The
host uses the existing 10-per-level rule at other levels.

The two- and three-unit radii remain estimates. These samples give no direct
comparison for empowered attacks, casts while standing in the pool, concurrent
veils or a Waterwall recipient equipped with other defenses.
[Native simulation](src/heroes/native/lorelai.rs) ·
[Packet observations](../../docs/native-abilities.md#lorelai-pool-registration-and-lifetime)
