"""Tk desktop window for adding and managing downloads."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tkinter as tk
from tkinter import filedialog, messagebox, ttk
from urllib.parse import urlsplit

from .queue import AlreadyRunning, DownloadQueue, data_directory
from .transfer import validate_url

BG = "#10151e"
SIDEBAR = "#151c27"
PANEL = "#1a2331"
HOVER = "#233347"
LINE = "#2a394b"
TEXT = "#edf4fd"
MUTED = "#a6b8cc"
ACCENT = "#64e4c5"
INK = "#0e2926"
BLUE = "#8dbbff"
AMBER = "#ffd29a"
RED = "#ffadae"

FILTERS = {
    "All downloads": None,
    "In progress": {"Queued", "Downloading", "Pausing", "Cancelling"},
    "Paused": {"Paused"},
    "Completed": {"Completed"},
    "Failed": {"Failed"},
    "Cancelled": {"Cancelled"},
}
COLUMNS = (("name", "File", 275, 155), ("status", "Status", 108, 96),
           ("progress", "Progress", 135, 120), ("size", "Size", 85, 70),
           ("speed", "Speed", 105, 87), ("eta", "Time left", 80, 70))


def bytes_text(value):
    if value is None:
        return "—"
    for unit in ("B", "KiB", "MiB", "GiB", "TiB"):
        if value < 1024 or unit == "TiB":
            return f"{value:.0f} {unit}" if unit == "B" else f"{value:.1f} {unit}"
        value /= 1024


def eta_text(job):
    if job.status != "Downloading" or job.total is None or job.rate <= 0:
        return "—"
    seconds = max(0, round((job.total - job.received) / job.rate))
    if seconds >= 3600:
        return f"{seconds // 3600}h {(seconds // 60) % 60}m"
    if seconds >= 60:
        return f"{seconds // 60}m {seconds % 60:02d}s"
    return f"{seconds}s"


def progress_text(job):
    if job.status == "Completed":
        fraction = 1
    elif not job.total:
        return bytes_text(job.received) if job.received else "—"
    else:
        fraction = min(1, job.received / job.total)
    squares = round(fraction * 6)
    return f'{"■" * squares}{"·" * (6 - squares)}   {round(fraction * 100)}%'


def panel(parent, color=PANEL, **options):
    return tk.Frame(parent, background=color, **options)


def label(parent, text="", *, size=10, color=TEXT, background=PANEL, weight="normal", **options):
    return tk.Label(parent, text=text, foreground=color, background=background,
                    font=("TkDefaultFont", size, weight), **options)


def icon(parent, size, background, foreground):
    canvas = tk.Canvas(parent, width=size, height=size, background=background, highlightthickness=0)
    center = size / 2
    scale = size / 40
    canvas.create_line(center, 8 * scale, center, 24 * scale, width=2.7 * scale, fill=foreground,
                       capstyle=tk.ROUND)
    canvas.create_line(13 * scale, 18 * scale, center, 25 * scale, 27 * scale, 18 * scale,
                       width=2.7 * scale, fill=foreground, capstyle=tk.ROUND, joinstyle=tk.ROUND)
    canvas.create_line(10 * scale, 27 * scale, 10 * scale, 32 * scale, 30 * scale, 32 * scale,
                       30 * scale, 27 * scale, width=2.4 * scale, fill=foreground, joinstyle=tk.ROUND,
                       capstyle=tk.ROUND)
    return canvas


class App:
    def __init__(self, root, queue):
        self.root, self.queue = root, queue
        self.filter = "All downloads"
        self.filters = {}
        self.jobs = {}
        self.row_values = {}
        self.dialog = None
        self.closing = False
        self.update_id = None
        root.title("Drift · Download Manager")
        root.geometry("1100x705")
        root.minsize(900, 550)
        root.configure(background=BG)
        root.protocol("WM_DELETE_WINDOW", self.close)
        root.bind("<Control-l>", lambda _event: self.add_dialog())
        if sys.platform == "darwin":
            root.bind("<Command-l>", lambda _event: self.add_dialog())
        self._style()
        self._build()
        self.queue.run_queued()
        self.refresh()

    def _style(self):
        style = ttk.Style(self.root)
        style.theme_use("clam")
        style.configure(".", background=PANEL, foreground=TEXT, font="TkDefaultFont")
        for name, bg, fg, active in [
            ("TButton", PANEL, TEXT, HOVER),
            ("Primary.TButton", ACCENT, INK, "#a5f4e1"),
            ("Nav.TButton", SIDEBAR, MUTED, HOVER),
            ("Active.Nav.TButton", HOVER, ACCENT, HOVER),
        ]:
            style.configure(name, background=bg, foreground=fg, bordercolor=bg, lightcolor=bg,
                            darkcolor=bg, padding=(11, 8), relief="flat", focuscolor=BLUE)
            style.map(name, background=[("active", active)], foreground=[("disabled", "#8292a5")])
        style.configure("Nav.TButton", anchor="w", padding=(12, 10))
        style.configure("Active.Nav.TButton", anchor="w", padding=(12, 10))
        style.configure("Treeview", background=PANEL, fieldbackground=PANEL, foreground=TEXT,
                        rowheight=44, borderwidth=0, lightcolor=PANEL, darkcolor=PANEL)
        style.map("Treeview", background=[("selected", HOVER)], foreground=[("selected", TEXT)])
        style.configure("Treeview.Heading", background=SIDEBAR, foreground=MUTED, padding=(5, 9),
                        relief="flat", borderwidth=0, lightcolor=LINE, darkcolor=LINE)
        style.map("Treeview.Heading", background=[("active", SIDEBAR)])
        style.configure("TEntry", fieldbackground=BG, foreground=TEXT, insertcolor=TEXT,
                        padding=(7, 6), bordercolor=LINE, lightcolor=LINE, darkcolor=LINE)
        style.configure("TSpinbox", fieldbackground=BG, foreground=TEXT, insertcolor=TEXT,
                        arrowcolor=TEXT, padding=(7, 5), bordercolor=LINE)
        style.configure("TScrollbar", background=HOVER, troughcolor=PANEL, arrowcolor=MUTED,
                        bordercolor=PANEL, lightcolor=HOVER, darkcolor=HOVER)

    def _build(self):
        sidebar = panel(self.root, SIDEBAR, width=207)
        sidebar.pack(side="left", fill="y")
        sidebar.pack_propagate(False)
        brand = panel(sidebar, SIDEBAR)
        brand.pack(fill="x", padx=20, pady=(26, 26))
        icon(brand, 38, ACCENT, INK).pack(side="left")
        label(brand, "Drift", size=21, weight="bold", background=SIDEBAR).pack(side="left", padx=11)
        label(sidebar, "LIBRARY", size=9, color=MUTED, weight="bold", background=SIDEBAR).pack(
            anchor="w", padx=25, pady=(0, 9))
        for name in FILTERS:
            button = ttk.Button(sidebar, text=name, style="Nav.TButton",
                                command=lambda chosen=name: self.select_filter(chosen))
            button.pack(fill="x", padx=13, pady=2)
            self.filters[name] = button
        label(sidebar, "Ctrl+L   Add links" if sys.platform != "darwin" else "⌘L   Add links",
              size=9, background=SIDEBAR, color=MUTED).pack(side="bottom", anchor="w", padx=25, pady=(9, 20))
        ttk.Button(sidebar, text="Settings", style="Nav.TButton", command=self.settings_dialog).pack(
            side="bottom", fill="x", padx=13)

        main = panel(self.root, BG)
        main.pack(side="left", fill="both", expand=True, padx=26, pady=24)
        main.grid_columnconfigure(0, weight=1)
        main.grid_rowconfigure(2, weight=1)
        heading = panel(main, BG)
        heading.grid(row=0, column=0, sticky="ew")
        self.title = label(heading, self.filter, size=25, weight="bold", background=BG)
        self.title.pack(side="left")
        ttk.Button(heading, text="+  Add download", style="Primary.TButton", command=self.add_dialog).pack(side="right")

        stats = panel(main, BG)
        stats.grid(row=1, column=0, sticky="ew", pady=(23, 20))
        self.stats = []
        for index, title in enumerate(("Downloading", "Combined speed", "Completed")):
            card = panel(stats, highlightbackground=LINE, highlightthickness=1)
            card.grid(row=0, column=index, sticky="nsew", padx=(0, 12 if index < 2 else 0))
            stats.grid_columnconfigure(index, weight=1, uniform="cards")
            label(card, title, size=9, color=MUTED).pack(anchor="w", padx=15, pady=(10, 1))
            value = label(card, size=18, weight="bold", color=ACCENT if index == 1 else TEXT)
            value.pack(anchor="w", padx=15, pady=(0, 10))
            self.stats.append(value)

        table = panel(main, highlightbackground=LINE, highlightthickness=1)
        table.grid(row=2, column=0, sticky="nsew")
        self.table = ttk.Treeview(table, columns=[column[0] for column in COLUMNS], show="headings", height=5)
        vertical = ttk.Scrollbar(table, orient="vertical", command=self.table.yview)
        horizontal = ttk.Scrollbar(table, orient="horizontal", command=self.table.xview)
        self.table.grid(row=0, column=0, sticky="nsew")
        vertical.grid(row=0, column=1, sticky="ns")
        horizontal.grid(row=1, column=0, sticky="ew")

        def set_scrollbar(bar, first, last):
            if float(first) == 0 and float(last) == 1:
                bar.grid_remove()
            else:
                bar.grid()
            bar.set(first, last)

        self.table.configure(yscrollcommand=lambda first, last: set_scrollbar(vertical, first, last),
                             xscrollcommand=lambda first, last: set_scrollbar(horizontal, first, last))
        table.grid_rowconfigure(0, weight=1)
        table.grid_columnconfigure(0, weight=1)
        for key, title, width, minimum in COLUMNS:
            self.table.heading(key, text=title, anchor="w")
            self.table.column(key, width=width, minwidth=minimum, stretch=key in {"name", "progress"})
        for status, color in [("Downloading", BLUE), ("Completed", ACCENT), ("Failed", RED), ("Paused", AMBER)]:
            self.table.tag_configure(status, foreground=color)
        self.table.bind("<<TreeviewSelect>>", lambda _event: self.selection_changed())
        self.table.bind("<Double-1>", self.open_row)
        self.empty = panel(table)
        icon(self.empty, 50, HOVER, ACCENT).pack(pady=(2, 12))
        self.empty_title = label(self.empty, size=15, weight="bold")
        self.empty_title.pack()
        self.empty_note = label(self.empty, color=MUTED, size=10)
        self.empty_note.pack(pady=(5, 2))

        actions = panel(main, BG)
        actions.grid(row=3, column=0, sticky="ew", pady=(12, 0))
        self.actions = {}
        for action, title in (
            ("pause", "Pause"), ("resume", "Resume / Retry"), ("cancel", "Cancel"),
            ("open", "Open file"), ("folder", "Open folder"), ("remove", "Remove"),
        ):
            button = ttk.Button(actions, text=title, command=lambda chosen=action: self.perform(chosen))
            button.pack(side="left", padx=(0, 6))
            self.actions[action] = button
        self.details = label(main, background=BG, color=MUTED, anchor="w", justify="left", wraplength=660)
        self.details.grid(row=4, column=0, sticky="ew", pady=(10, 0))
        main.bind("<Configure>", lambda event: self.details.configure(wraplength=max(300, event.width - 6)))

    def select_filter(self, name):
        self.filter = name
        self.render()

    def refresh(self):
        self.update_id = None
        self.render()
        if not self.closing:
            self.update_id = self.root.after(260, self.refresh)

    def render(self):
        jobs, settings, save_error = self.queue.snapshot()
        self.jobs = {job.id: job for job in jobs}
        self.settings = settings
        self.save_error = save_error
        statuses = FILTERS[self.filter]
        self.title.configure(text=self.filter)
        active = [job for job in jobs if job.status == "Downloading"]
        self.stats[0].configure(text=str(len(active)))
        rate = sum(job.rate for job in active)
        self.stats[1].configure(text=f"{bytes_text(rate)}/s")
        self.stats[2].configure(text=str(sum(job.status == "Completed" for job in jobs)))
        for name, match in FILTERS.items():
            count = len(jobs) if match is None else sum(job.status in match for job in jobs)
            self.filters[name].configure(text=f"{name}   {count}",
                                         style="Active.Nav.TButton" if name == self.filter else "Nav.TButton")
        visible = [job for job in reversed(jobs) if statuses is None or job.status in statuses]
        ids = {job.id for job in visible}
        for key in list(self.row_values):
            if key not in ids:
                self.table.delete(key)
                del self.row_values[key]
        for index, job in enumerate(visible):
            values = (job.name, job.status, progress_text(job), bytes_text(job.total),
                      f"{bytes_text(job.rate)}/s" if job.rate else "—", eta_text(job))
            if job.id not in self.row_values:
                self.table.insert("", index, iid=job.id, values=values, tags=(job.status,))
            elif self.row_values[job.id] != values:
                self.table.item(job.id, values=values, tags=(job.status,))
            self.row_values[job.id] = values
        if visible:
            self.empty.place_forget()
        else:
            self.empty_title.configure(text="No downloads yet" if not jobs else "No downloads in this view")
            self.empty_note.configure(text="Add a link to start downloading." if not jobs else "")
            self.empty.place(relx=0.5, rely=0.52, anchor="center")
        self.selection_changed()

    def selection_changed(self):
        selected = [self.jobs[key] for key in self.table.selection() if key in self.jobs]
        statuses = {job.status for job in selected}
        eligible = {
            "pause": bool(statuses & {"Queued", "Downloading"}),
            "resume": bool(statuses & {"Paused", "Failed", "Cancelled"}),
            "cancel": bool(statuses & {"Queued", "Downloading", "Pausing", "Paused", "Failed"}),
            "remove": bool(statuses & {"Paused", "Failed", "Cancelled", "Completed"}),
            "open": len(selected) == 1 and statuses == {"Completed"},
            "folder": len(selected) == 1,
        }
        for action, button in self.actions.items():
            button.state(["!disabled"] if eligible[action] and not self.closing else ["disabled"])
        if self.save_error:
            detail = self.save_error
        elif self.closing:
            detail = "Pausing transfers before closing…"
        elif len(selected) == 1:
            job = selected[0]
            if job.error:
                detail = job.error
            else:
                host = urlsplit(job.url).hostname
                transferred = f"{bytes_text(job.received)} received" if job.received else ""
                detail = "   ·   ".join(part for part in (host, transferred, job.path or job.folder) if part)
        elif selected:
            detail = f"{len(selected)} downloads selected"
        else:
            detail = f"Download folder   {self.settings.folder}"
        self.details.configure(text=detail)

    def open_row(self, event):
        key = self.table.identify_row(event.y)
        if key and self.jobs[key].status == "Completed":
            self.open_item(Path(self.jobs[key].path))

    def perform(self, action):
        keys = self.table.selection()
        if not keys or self.closing:
            return
        if action == "cancel" and not messagebox.askokcancel(
            "Cancel downloads?", "Partial data for the selected downloads will be deleted.", parent=self.root
        ):
            return
        try:
            if action in {"open", "folder"}:
                job = self.jobs[keys[0]]
                self.open_item(Path(job.path if action == "open" else job.folder))
            else:
                self.queue.action(keys, action)
        except OSError as error:
            messagebox.showerror("Drift", str(error), parent=self.root)
        self.render()

    def open_item(self, path):
        try:
            if not path.exists():
                raise OSError("This file or folder is no longer at its saved location.")
            if sys.platform == "win32":
                os.startfile(path)
            else:
                opener = "open" if sys.platform == "darwin" else "xdg-open"
                if not shutil.which(opener):
                    raise OSError(f"Could not open this location. {opener} is unavailable.")
                subprocess.Popen([opener, str(path)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except OSError as error:
            messagebox.showerror("Drift", str(error), parent=self.root)

    def modal(self, title):
        if self.closing:
            return None
        if self.dialog is not None:
            self.dialog.lift()
            return None
        window = tk.Toplevel(self.root, background=PANEL, padx=22, pady=18)
        self.dialog = window
        window.title(title)
        window.transient(self.root)
        window.geometry(f"+{self.root.winfo_rootx() + 110}+{self.root.winfo_rooty() + 75}")

        def dismiss():
            self.dialog = None
            window.destroy()

        window.protocol("WM_DELETE_WINDOW", dismiss)
        window.bind("<Escape>", lambda _event: dismiss())
        window.grab_set()
        return window, dismiss

    def folder_picker(self, window, variable):
        row = panel(window)
        row.pack(fill="x")
        ttk.Entry(row, textvariable=variable).pack(side="left", fill="x", expand=True, padx=(0, 8))

        def choose():
            initial = Path(variable.get()).expanduser()
            selected = filedialog.askdirectory(parent=window, initialdir=initial if initial.is_dir() else Path.home())
            if selected:
                variable.set(selected)

        ttk.Button(row, text="Browse…", command=choose).pack(side="right")

    def add_dialog(self):
        modal = self.modal("Add downloads")
        if modal is None:
            return
        window, dismiss = modal
        label(window, "Download links", size=16, weight="bold").pack(anchor="w")
        label(window, "Paste one direct HTTP or HTTPS link per line.", color=MUTED).pack(anchor="w", pady=(4, 9))
        urls = tk.Text(window, height=6, width=57, wrap="char", background=BG, foreground=TEXT,
                       selectbackground=HOVER, insertbackground=TEXT, relief="flat", padx=9, pady=8,
                       highlightbackground=LINE, highlightcolor=ACCENT, highlightthickness=1)
        urls.pack(fill="both", expand=True)
        try:
            clipboard = self.root.clipboard_get().strip()
            links = [link for link in clipboard.splitlines() if link.strip()]
            if links and all(validate_url(link) for link in links):
                urls.insert("1.0", "\n".join(links))
                urls.tag_add("sel", "1.0", "end-1c")
        except (tk.TclError, ValueError):
            pass
        label(window, "Save to", weight="bold").pack(anchor="w", pady=(15, 6))
        folder = tk.StringVar(value=self.settings.folder)
        self.folder_picker(window, folder)
        error = label(window, color=RED, wraplength=460, justify="left")
        error.pack(anchor="w", pady=(7, 0))

        def submit():
            try:
                links = [line.strip() for line in urls.get("1.0", "end").splitlines() if line.strip()]
                self.queue.add(links, folder.get().strip())
            except (ValueError, OSError) as failure:
                error.configure(text=str(failure))
                return
            dismiss()
            self.select_filter("All downloads")

        buttons = panel(window)
        buttons.pack(fill="x", pady=(8, 0))
        ttk.Button(buttons, text="Cancel", command=dismiss).pack(side="right", padx=(8, 0))
        ttk.Button(buttons, text="Start downloads", style="Primary.TButton", command=submit).pack(side="right")
        window.bind("<Control-Return>", lambda _event: submit())
        urls.focus_set()

    def settings_dialog(self):
        modal = self.modal("Drift settings")
        if modal is None:
            return
        window, dismiss = modal
        window.minsize(465, 0)
        label(window, "Settings", size=16, weight="bold").pack(anchor="w", pady=(0, 12))
        folder = tk.StringVar(value=self.settings.folder)
        label(window, "Default download folder").pack(anchor="w", pady=(2, 4))
        self.folder_picker(window, folder)
        active = tk.StringVar(value=str(self.settings.active))
        connections = tk.StringVar(value=str(self.settings.connections))
        for title, variable, maximum in [("Simultaneous downloads", active, 5), ("Connections per file", connections, 8)]:
            row = panel(window)
            row.pack(fill="x", pady=(12, 0))
            label(row, title).pack(side="left")
            ttk.Spinbox(row, textvariable=variable, from_=1, to=maximum, width=5).pack(side="right")
        error = label(window, color=RED, wraplength=400, justify="left")
        error.pack(anchor="w", pady=(7, 0))

        def submit():
            try:
                if not folder.get().strip() or not active.get().isdigit() or not connections.get().isdigit():
                    raise ValueError("Enter a folder and numerical limits.")
                self.queue.configure(folder.get().strip(), int(active.get()), int(connections.get()))
            except (ValueError, OSError) as failure:
                error.configure(text=str(failure))
                return
            dismiss()
            self.render()

        buttons = panel(window)
        buttons.pack(fill="x", pady=(8, 0))
        ttk.Button(buttons, text="Cancel", command=dismiss).pack(side="right", padx=(8, 0))
        ttk.Button(buttons, text="Save settings", style="Primary.TButton", command=submit).pack(side="right")

    def close(self):
        if not self.closing:
            self.closing = True
            if self.update_id is not None:
                self.root.after_cancel(self.update_id)
            self.queue.begin_close()
            self.render()
        try:
            if self.queue.finish_close():
                self.root.destroy()
            else:
                self.root.after(150, self.close)
        except OSError as error:
            if messagebox.askretrycancel("Could not save the queue", str(error), parent=self.root):
                self.root.after(10, self.close)
            else:
                self.root.destroy()


def main():
    root = tk.Tk()
    try:
        queue = DownloadQueue(data_directory())
    except (AlreadyRunning, OSError, ValueError) as error:
        root.withdraw()
        messagebox.showerror("Drift", str(error), parent=root)
        root.destroy()
        return 1
    App(root, queue)
    root.mainloop()
    return 0
