import unittest
from types import SimpleNamespace
from unittest.mock import MagicMock, patch

from nightwire import telemetry


def process(pid, rss, seconds):
    proc = MagicMock(pid=pid)
    proc.create_time.return_value = 1
    proc.memory_info.return_value = SimpleNamespace(rss=rss * telemetry.MIB, private=0)
    proc.cpu_times.return_value = SimpleNamespace(user=seconds, system=0)
    return proc


class TelemetryTests(unittest.TestCase):
    def test_tree_boundaries_cpu_and_pid_reuse(self):
        worker = process(1, 40, 6)
        supervisor = process(2, 20, 0)
        supervisor.cmdline.return_value = ["python", "supervisor.py"]
        shell = process(3, 120, 10)
        shell.cmdline.return_value = ["powershell"]
        agent = process(4, 150, 1)
        worker.parents.return_value = [supervisor, shell]
        worker.children.return_value = [agent]
        with (
            patch.object(telemetry.psutil, "Process", return_value=worker),
            patch.object(telemetry.psutil, "virtual_memory", return_value=SimpleNamespace(total=2, available=1)),
            patch.object(telemetry.time, "monotonic", return_value=110),
            patch.object(telemetry.os, "cpu_count", return_value=4),
            patch.object(telemetry, "gpu_sample", side_effect=OSError) as gpu,
        ):
            _, data = telemetry.sample({(1, 1): (100, 2), (4, 0): (100, 10)})
        self.assertEqual(data["nw_rss"], 60)
        self.assertEqual(data["child_rss"], 150)
        self.assertEqual(data["nw_cpu"], 10)
        self.assertNotIn("child_cpu", data)
        gpu.assert_called_once_with({"1", "2", "4"})
        self.assertIsNone(data["gpu"])
