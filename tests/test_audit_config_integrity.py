"""Preserve literal mapping keys when editing imported configuration data."""

import pytest

from gallery_dl_app.composer import parse_typed_config_value
from gallery_dl_app.config_value_editor import StructuredConfigEditor


@pytest.mark.parametrize("mapping", [
    {" ": "_", "-": " "},
    {" leading": "first", "leading": "second"},
    {"trailing ": "first", "trailing": "second"},
    {"": "fallback", " ": "space replacement"},
])
def test_mapping_keys_round_trip_without_trimming(mapping):
    editor = StructuredConfigEditor(parse_typed_config_value, allowed_types=("object",), allow_default_key="" in mapping)
    editor.set_value(mapping)
    assert editor.value() == mapping
    editor.table.cellWidget(0, 2).setText("new value")
    expected = {**mapping, next(iter(mapping)): "new value"}
    assert editor.value() == expected


def test_literal_duplicate_mapping_keys_are_still_rejected():
    snapshot = {"mode": "object", "allow_default_key": True, "rows": [[" ", "text", "one"], [" ", "text", "two"]]}
    with pytest.raises(ValueError, match="unique"):
        StructuredConfigEditor.parse_snapshot(snapshot, parse_typed_config_value)
