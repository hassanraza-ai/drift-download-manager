"""Persistent queue and worker coordination for the desktop app."""

from dataclasses import asdict, dataclass, replace
import os
from pathlib import Path
import sys
from threading import Event, RLock, Thread
import time
from uuid import UUID, uuid4

from .transfer import (
    DownloadError, Paused, check_paused, clean_stage, download, filename_for,
    publish, read_json, recover_published, validate_url, write_json,
)


class AlreadyRunning(Exception):
    """Another instance is using this queue."""


def data_directory():
    if sys.platform == "win32":
        base = Path(os.environ.get("LOCALAPPDATA") or Path.home() / "AppData" / "Local")
    elif sys.platform == "darwin":
        base = Path.home() / "Library" / "Application Support"
    else:
        base = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local" / "share")
    return base / "Drift"


def lock_queue(directory):
    lock = (directory / "queue.lock").open("a+b")
    try:
        if os.name == "nt":
            import msvcrt

            lock.seek(0)
            msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        lock.close()
        raise AlreadyRunning("Drift is already open.") from None
    return lock


@dataclass
class Settings:
    folder: str
    active: int = 2
    connections: int = 4


@dataclass
class Job:
    id: str
    url: str
    folder: str
    name: str
    status: str = "Queued"
    received: int = 0
    total: int | None = None
    path: str = ""
    error: str = ""
    rate: float = 0

    @property
    def stage(self):
        return Path(self.folder) / f".drift-{self.id}.partial"


@dataclass
class Worker:
    stop: Event
    thread: Thread


class DownloadQueue:
    def __init__(self, directory):
        self.directory = directory
        directory.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.state_path = directory / "queue.json"
        self.lock_file = lock_queue(directory)
        self.lock = RLock()
        self.workers = {}
        self.closing = False
        self.save_error = ""
        try:
            self._load()
        except BaseException:
            self.lock_file.close()
            raise

    def _load(self):
        self.settings = Settings(str(Path.home() / "Downloads"))
        self.jobs = {}
        try:
            state = read_json(self.state_path)
        except FileNotFoundError:
            return
        try:
            self.settings = Settings(**state["settings"])
            if not 1 <= self.settings.active <= 5 or not 1 <= self.settings.connections <= 8:
                raise ValueError
            for record in state["jobs"]:
                job = Job(**record)
                if UUID(job.id).hex != job.id or not Path(job.folder).is_absolute():
                    raise ValueError
                self.jobs[job.id] = job
        except (AttributeError, KeyError, TypeError, ValueError):
            raise ValueError("Drift could not read the saved download queue.") from None
        changed = False
        cleanup = []
        for job in self.jobs.values():
            if job.status not in {"Completed", "Cancelled"}:
                recovered = recover_published(job.stage, Path(job.folder))
                if recovered is not None:
                    job.path, job.name, job.status = str(recovered), recovered.name, "Completed"
                    job.received = job.total = recovered.stat().st_size
                    job.error = ""
                    changed = True
                elif job.status == "Cancelling":
                    job.status, job.received, job.error = "Cancelled", 0, ""
                    changed = True
                elif job.status in {"Downloading", "Pausing"}:
                    job.status = "Paused"
                    changed = True
            if job.status in {"Completed", "Cancelled"}:
                cleanup.append(job.stage)
        if changed:
            self._save()
        for stage in cleanup:
            clean_stage(stage)

    def _save(self):
        write_json(self.state_path, {
            "settings": asdict(self.settings),
            "jobs": [asdict(job) | {"rate": 0} for job in self.jobs.values()],
        })
        self.save_error = ""

    def snapshot(self):
        with self.lock:
            return [replace(job) for job in self.jobs.values()], replace(self.settings), self.save_error

    def configure(self, folder, active, connections):
        if not 1 <= active <= 5 or not 1 <= connections <= 8:
            raise ValueError("Choose 1–5 simultaneous downloads and 1–8 connections.")
        folder = Path(folder).expanduser().resolve()
        folder.mkdir(parents=True, exist_ok=True)
        with self.lock:
            previous = self.settings
            self.settings = Settings(str(folder), active, connections)
            try:
                self._save()
            except OSError:
                self.settings = previous
                raise
            self._dispatch()

    def add(self, urls, folder=None):
        urls = [validate_url(url) for url in urls]
        if not urls:
            raise ValueError("Enter at least one URL.")
        with self.lock:
            target = Path(folder or self.settings.folder).expanduser().resolve()
            target.mkdir(parents=True, exist_ok=True)
            jobs = [Job(uuid4().hex, url, str(target), filename_for(url)) for url in urls]
            self.jobs.update((job.id, job) for job in jobs)
            try:
                self._save()
            except OSError:
                for job in jobs:
                    del self.jobs[job.id]
                raise
            self._dispatch()
            return [job.id for job in jobs]

    def run_queued(self):
        with self.lock:
            self._dispatch()

    def _dispatch(self):
        if self.closing or self.save_error:
            return
        for job in self.jobs.values():
            if len(self.workers) >= self.settings.active:
                break
            if job.status == "Queued" and job.id not in self.workers:
                job.status = "Downloading"
                stop = Event()
                thread = Thread(target=self._run, args=(job.id, self.settings.connections, stop), daemon=True)
                self.workers[job.id] = Worker(stop, thread)
                thread.start()

    def action(self, ids, action):
        with self.lock:
            previous = self.jobs.copy()
            self.jobs = {key: replace(job) for key, job in previous.items()}
            interrupted, cleanup = [], []
            for key in ids:
                job = self.jobs.get(key)
                if job is None:
                    continue
                worker = self.workers.get(key)
                if action == "pause":
                    if job.status == "Downloading":
                        job.status = "Pausing"
                        interrupted.append(worker)
                    elif job.status == "Queued":
                        job.status = "Paused"
                elif action == "resume" and job.status in {"Paused", "Failed", "Cancelled"}:
                    job.status, job.error = "Queued", ""
                elif action == "cancel":
                    if job.status in {"Downloading", "Pausing"}:
                        job.status = "Cancelling"
                        interrupted.append(worker)
                    elif job.status in {"Queued", "Paused", "Failed"}:
                        job.status, job.received, job.error = "Cancelled", 0, ""
                        cleanup.append(job.stage)
                elif action == "remove" and worker is None and job.status != "Queued":
                    cleanup.append(job.stage)
                    del self.jobs[key]
            try:
                self._save()
            except OSError:
                self.jobs = previous
                raise
            for worker in interrupted:
                worker.stop.set()
            for stage in cleanup:
                clean_stage(stage)
            self._dispatch()

    def _run(self, key, connections, stop):
        with self.lock:
            job = replace(self.jobs[key])
        sample_time = time.monotonic()
        sample_bytes = 0

        def report(source, received):
            nonlocal sample_time, sample_bytes
            with self.lock:
                current = self.jobs[key]
                current.name, current.received, current.total = source.name, received, source.size
                current.rate = 0
                sample_time, sample_bytes = time.monotonic(), 0

        def advance(size):
            nonlocal sample_time, sample_bytes
            with self.lock:
                current = self.jobs[key]
                current.received += size
                sample_bytes += size
                now = time.monotonic()
                elapsed = now - sample_time
                if elapsed >= 0.3:
                    measured = sample_bytes / elapsed
                    current.rate = current.rate * 0.4 + measured * 0.6 if current.rate else measured
                    sample_time, sample_bytes = now, 0

        error = None
        staged = None
        try:
            staged = download(job.url, job.stage, connections, stop, report, advance)
            check_paused(stop)
            with staged.open("r+b") as completed:
                os.fsync(completed.fileno())
        except Paused:
            pass
        except Exception as failure:
            error = failure
        with self.lock:
            job = self.jobs[key]
            try:
                if job.status == "Cancelling":
                    job.status, job.received, job.error = "Cancelled", 0, ""
                elif stop.is_set() or (staged is None and error is None):
                    job.status = "Paused"
                elif error is not None:
                    raise error
                else:
                    check_paused(stop)
                    path = publish(job.stage, staged, Path(job.folder), job.name)
                    job.name, job.path, job.status = path.name, str(path), "Completed"
                    job.total = job.received
            except (OSError, DownloadError, ValueError) as failure:
                job.status, job.error = "Failed", str(failure)
            except Exception:
                job.status, job.error = "Failed", "The download could not be completed."
            finally:
                job.rate = 0
                del self.workers[key]
                try:
                    self._save()
                except OSError as failure:
                    self.save_error = f"Could not save the queue. {failure}"
                else:
                    if job.status in {"Completed", "Cancelled"}:
                        clean_stage(job.stage)
                self._dispatch()

    def begin_close(self):
        with self.lock:
            self.closing = True
            for key, worker in self.workers.items():
                if self.jobs[key].status == "Downloading":
                    self.jobs[key].status = "Pausing"
                worker.stop.set()

    def finish_close(self):
        with self.lock:
            if self.workers:
                return False
            self._save()
            for job in self.jobs.values():
                if job.status in {"Completed", "Cancelled"}:
                    clean_stage(job.stage)
            self.lock_file.close()
            return True
