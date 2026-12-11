"""Keep queue filters and displayed results in sync with job state."""

from gallery_dl_app.models import JobResult
from tests.test_config_guided_media import isolated_window


def test_status_filter_updates_when_a_job_changes_state():
    with isolated_window() as (_, window):
        window.txt_commands.setPlainText("https://example.com/item")
        assert window._rebuild_from_text()
        window.combo_filter.setCurrentText("Done")
        assert window.tbl_queue.isRowHidden(0)
        window.set_queue_status(0, "done")
        assert not window.tbl_queue.isRowHidden(0)
        window.set_queue_status(0, "failed")
        assert window.tbl_queue.isRowHidden(0)
        window.search_queue.setText("different-site")
        window.set_queue_status(0, "done")
        assert window.tbl_queue.isRowHidden(0)


def test_repopulating_the_queue_keeps_completed_status_and_counts():
    with isolated_window() as (_, window):
        window.txt_commands.setPlainText("https://example.com/item\nhttps://example.com/next")
        assert window._rebuild_from_text()
        window.results[0] = JobResult(idx=0, status="done", downloaded=7, skipped=2, errors=1, warnings=3)
        window.done_indices.add(0)
        window.combo_filter.setCurrentText("Done")
        window.populate_queue_table()
        assert window.tbl_queue.item(0, window.COL_STATUS).text() == "done"
        assert window.tbl_queue.item(0, window.COL_STATS).text() == "7/2/1/3"
        assert not window.tbl_queue.isRowHidden(0)
        assert window.tbl_queue.isRowHidden(1)


def test_repopulating_the_queue_keeps_running_rows_visible():
    with isolated_window() as (_, window):
        window.txt_commands.setPlainText("https://example.com/item")
        assert window._rebuild_from_text()
        window.active_job_indices.add(0)
        window.combo_filter.setCurrentText("Running")
        window.populate_queue_table()
        assert window.tbl_queue.item(0, window.COL_STATUS).text() == "running"
        assert not window.tbl_queue.isRowHidden(0)
