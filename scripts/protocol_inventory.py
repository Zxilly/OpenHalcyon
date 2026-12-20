"""Inventory observations for one actor on one ordered server stream.

Item grants, removals and activations refer to the same physical handle.
Keep the last template after retirement for sale notices only. A previous
owner or a sold unit can never establish a live action.
"""

from dataclasses import dataclass
import struct

STACK_EXISTING = 0xFFFFFFFF
STACK_LIMIT = 5
INFUSIONS = {493, 494}
TARGETED = 0
ACTIVATION = struct.Struct(">III8xB")
WORD = struct.Struct(">I")
ITEM_CAPACITY = 10
ITEM_COUNT = 350
ITEM_IDS = ITEM_COUNT + WORD.size
ITEM_HANDLES = ITEM_IDS + WORD.size * ITEM_CAPACITY
ITEM_STACKS = ITEM_HANDLES + WORD.size * ITEM_CAPACITY


def slots(body):
    """Read only complete 03F3 equipment fields. A preview has none."""
    if len(body) < ITEM_STACKS + WORD.size * ITEM_CAPACITY:
        return
    count = WORD.unpack_from(body, ITEM_COUNT)[0]
    for index in range(min(count, ITEM_CAPACITY)):
        yield tuple(
            WORD.unpack_from(body, column + WORD.size * index)[0]
            for column in (ITEM_IDS, ITEM_HANDLES, ITEM_STACKS)
        )


@dataclass(slots=True)
class Stack:
    item: int
    units: int


class Inventory:
    def __init__(self):
        self.live = {}
        self.retired = {}

    def status(self, instance):
        if instance in self.live:
            return "held"
        return "removed" if instance in self.retired else "not-seen"

    def template(self, instance):
        stack = self.live.get(instance)
        return stack.item if stack else None

    def held(self):
        return {instance: stack.item for instance, stack in self.live.items()}

    def grant(self, item, instance, units=1):
        if not item or not instance or not 1 <= units <= STACK_LIMIT:
            return False
        if instance == STACK_EXISTING:
            # An addition has no handle of its own. Use the lowest matching
            # partial stack. A snapshot with this sentinel is invalid.
            for key in sorted(self.live):
                stack = self.live[key]
                if stack.item == item and units == 1 and stack.units < STACK_LIMIT:
                    stack.units += 1
                    return True
            return False
        if instance in self.live:
            return self.live[instance].item == item
        self.live[instance] = Stack(item, units)
        self.retired.pop(instance, None)
        return True

    def consume(self, instance):
        stack = self.live.get(instance)
        if stack is None:
            return None
        stack.units -= 1
        if not stack.units:
            self.retired[instance] = self.live.pop(instance).item
        return stack.item

    def activate(self, body):
        actor, instance, target, mode = ACTIVATION.unpack_from(body)
        item = self.template(instance)
        # Full inventory infusions consume on targeted self use. The
        # ordinary self-cast form and stackable devices receive a 044B.
        if item in INFUSIONS and mode == TARGETED and actor == target:
            self.consume(instance)
        return item

    def sale(self, instance):
        # 044D records the sale. Only 044B changes the physical count.
        return self.template(instance) or self.retired.get(instance)
