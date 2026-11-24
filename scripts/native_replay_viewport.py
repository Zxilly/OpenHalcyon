"""Layout coordinates for the witnessed 2340×1080 native game viewport."""

from PIL import Image, ImageChops, ImageStat

SCREEN = (2340, 1080)
SIDE_INSET = 90
CONTENT_WIDTH = SCREEN[0] - SIDE_INSET


def native_inset(image):
    """Return the physical x origin, or None when the viewport is ambiguous."""
    if image.size != SCREEN:
        raise ValueError("unrecognized 147219 capture size")
    left = max(ImageStat.Stat(image.crop((0, 150, 70, 930))).mean)
    right = max(ImageStat.Stat(image.crop((2270, 150, 2340, 930))).mean)
    if left < 3 and right > 9:
        return SIDE_INSET
    if right < 3 and left > 9:
        return 0
    return None


def align(image, origin):
    if origin != SIDE_INSET:
        return image
    canonical = Image.new("RGB", SCREEN)
    canonical.paste(image.crop((origin, 0, SCREEN[0], SCREEN[1])), (0, 0))
    return canonical


def open_rgb(path):
    with Image.open(path) as source:
        return source.convert("RGB")


def compare_native_region(actual, reference, physical_box):
    """Compare the archival physical ROI in the current raw orientation."""
    actual_origin = native_inset(actual)
    reference_origin = native_inset(reference)
    if actual_origin is None or reference_origin is None:
        raise ValueError("could not locate a unique native game viewport")
    left, top, right, bottom = physical_box
    if not (reference_origin <= left < right <= reference_origin + CONTENT_WIDTH
            and 0 <= top < bottom <= SCREEN[1]):
        raise ValueError("reference region extends outside its native viewport")
    delta = actual_origin - reference_origin
    actual_box = (left + delta, top, right + delta, bottom)
    difference = ImageChops.difference(actual.crop(actual_box), reference.crop(physical_box))
    return sum(ImageStat.Stat(difference).mean) / 3, delta


def physical_click(x, y, offset):
    """Map a reference-profile native tap into the current physical frame."""
    physical_x = x + offset
    if not (0 <= physical_x < SCREEN[0] and 0 <= y < SCREEN[1]):
        raise ValueError("transformed native tap is outside the observed screen")
    return physical_x, y
