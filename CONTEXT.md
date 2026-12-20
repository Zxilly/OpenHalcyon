# Game rules

**Rule** — A decision owned by the simulation or the presentation layer. It has a
scope (mode, owner and ability or item), a point in the tick when it applies and
an observable result. A rule can be a typed table entry or a function.

**Cast plan** — The result of checking an ability request against the current
room. It selects an executor and specifies its target and resource commitments.
A preview reports the decision without committing it. A windup may still fail
its release checks.

**Contact** — One attempt to affect one target. The actor that started a cast,
the source of damage, the projectile origin and the actor credited with an
outcome can differ. A new contact can occur inside another contact.

**Impact** — The part of a contact that resolves damage. A defender can reject a
contact, absorb damage or lose health. An impact can have zero health loss.

**Receipt** — The measured quantities for one impact. The offered amount, shield
absorption, unclamped health damage, actual loss and displayed amount have
distinct consumers.

**Pulse** — One scheduled occurrence of a repeating effect. Its due tick and
weight belong to the effect's clock. A pulse can produce several contacts.

**Projection** — The ordered messages that a single authorized viewer receives
for simulation facts. Each viewer uses its own slot table and connection
generation.

**Witness** — Evidence that a particular contact could be seen or that a
particular connection received an earlier grant or launch. Scope it to that
contact or that connection. Reusing an actor slot cannot transfer a witness.

**Committed strike** — A strike whose remaining components have already been
accepted against a living target. The first lethal component owns the defeat.
The other components can finish before its one payout.

**Lifetime** — The interval over which an instance exists. An instance can end
implicitly at its deadline or require an explicit removal. A visible marker can
have a different clock from the underlying instance.

**Snapshot** — State at a specified boundary. For example, a damage snapshot
records which attributes were sampled at launch. A recording keyframe represents
state before the events of its tick.

See [Adding game rules](docs/game-rules.md) for the implementation and test path.
