"""Independent inventory transitions shared by the field and hero reports."""

import struct
import unittest

from protocol_inventory import Inventory
import protocol_parity_fields as fields
import protocol_parity_heroes as heroes


def hero(units=0):
    body = bytearray(750)
    struct.pack_into(">IIII", body, 0, 915, 0, 1503, 1)
    if units:
        struct.pack_into(">II", body, 350, 1, 481)
        struct.pack_into(">I", body, 394, 2004)
        struct.pack_into(">I", body, 434, units)
    return 0x03F3, bytes(body)


def use(instance, target, mode):
    return 0x044C, struct.pack(">III8xBx", 1503, instance, target, mode)


def cancel(instance):
    # Retail item cancels carry 00 01: byte 8 = cancel_shared, byte 9 = is_item
    # (`libGameKindred.so` 0xc5a0ac).
    return 0x043C, struct.pack(">IIBB4x", 1503, instance, 0, 1)


class Holdings(unittest.TestCase):
    def test_only_the_lowest_matching_nonfull_handle_grows(self):
        inventory = Inventory()
        self.assertFalse(inventory.grant(481, 0xFFFFFFFF))
        self.assertTrue(inventory.grant(481, 2010, 3))
        self.assertTrue(inventory.grant(495, 2000, 2))
        self.assertTrue(inventory.grant(481, 2004, 4))
        self.assertFalse(inventory.grant(495, 2010))
        self.assertTrue(inventory.grant(481, 2004))
        snapshot = inventory.held()
        for _ in range(3):
            self.assertTrue(inventory.grant(481, 0xFFFFFFFF))
        self.assertFalse(inventory.grant(481, 0xFFFFFFFF))
        self.assertIsNone(inventory.consume(0xFFFFFFFF))
        for _ in range(5):
            self.assertEqual(inventory.consume(2004), 481)
            self.assertEqual(inventory.consume(2010), 481)
        self.assertEqual(snapshot, {2000: 495, 2004: 481, 2010: 481})
        self.assertEqual(inventory.held(), {2000: 495})
        self.assertEqual(inventory.sale(2004), 481)
        self.assertIsNone(inventory.activate(use(2004, 0xFFFFFFFF, 1)[1]))
        self.assertTrue(inventory.grant(518, 2004))
        self.assertEqual(inventory.sale(2004), 518)

    def test_reports_follow_remaining_units_through_consumption_sale_and_rejoin(self):
        add = 0x043D, bytes.fromhex("000005df000001e1ffffffff0000")
        consume = 0x044B, bytes.fromhex("000005df000007d4000100000000")
        sale = 0x044D, struct.pack(">II6x", 1503, 2004)
        clear = cancel(2004)
        packets = [
            hero(1), add, consume, use(2004, 0xFFFFFFFF, 1), clear,
            sale, clear, consume, clear, hero(2), consume, clear, hero(), clear,
        ]
        shapes = fields.collect(packets)
        self.assertEqual(shapes["044C", "inventory", "held"], 1)
        self.assertEqual(shapes["043C", "inventory", "held"], 3)
        self.assertEqual(shapes["043C", "inventory", "removed"], 1)
        self.assertEqual(shapes["043C", "inventory", "not-seen"], 1)
        detail = heroes.collect(packets)
        self.assertEqual(detail["915", "cancel", "item=481", "item_flag=1", "shared=0"], 3)
        self.assertEqual(detail["915", "cancel", "item=unknown", "item_flag=1", "shared=0"], 2)

    def test_only_a_targeted_self_infusion_consumes_without_a_later_removal(self):
        for item, target, mode, held in (
            (493, 1503, 0, False), (494, 1503, 0, False),
            (494, 1503, 2, True), (494, 1502, 0, True), (481, 1503, 0, True),
        ):
            with self.subTest(item=item, target=target, mode=mode):
                packets = [
                    hero(), (0x043D, struct.pack(">III2x", 1503, item, 2004)),
                    use(2004, target, mode), cancel(2004),
                ]
                shapes = fields.collect(packets)
                self.assertEqual(shapes["044C", "inventory", "held"], 1)
                status = "held" if held else "removed"
                self.assertEqual(shapes["043C", "inventory", status], 1)
                detail = heroes.collect(packets)
                key = f"item={item}" if held else "item=unknown"
                self.assertEqual(detail["915", "cancel", key, "item_flag=1", "shared=0"], 1)


if __name__ == "__main__":
    unittest.main()
