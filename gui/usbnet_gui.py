#!/usr/bin/env python3
"""Denizli Garaj USB Paylaşım Yazılımı — arayüz (sade, Türkçe, açık/koyu/sistem tema)."""
from __future__ import annotations

import json
import os
import socket
import subprocess
import sys
import threading
import time
import tkinter as tk
from tkinter import messagebox, simpledialog

APP_NAME = "Denizli Garaj USB Paylaşım Yazılımı"
APP_VER = "1.3.0"
GITHUB_REPO = "sadred/denizli-garaj-usb-paylasim"
RELEASE_API = f"https://api.github.com/repos/{GITHUB_REPO}/releases/latest"
CTL_ADDR = ("127.0.0.1", 15476)

TITLE = APP_NAME
T_LOCAL = "Yerel"
T_REMOTE = "Uzak"
T_ADD_SERVER = "+ Sunucu Ekle"
T_ONLY_SHARED = "Sadece paylaşılanlar"
T_REFRESH = "Yenile"
T_SHARE = "Paylaş"
T_STOP = "Durdur"
T_CONNECT = "Bağlan"
T_DISCONNECT = "Bağlantıyı Kes"
THEME_LABELS = {"sistem": "Sistem", "acik": "Açık", "koyu": "Koyu"}
THEME_ORDER = ["sistem", "acik", "koyu"]

LIGHT = dict(bg="#F4F6FB", card="#FFFFFF", surf="#F1F5F9", text="#0F172A", sub="#64748B",
             line="#E2E8F0", accent="#2563EB", accent_hover="#1D4ED8", on_accent="#FFFFFF",
             soft="#EAF1FE", btn="#FFFFFF", btnline="#D8DFEA", seg="#E9EEF6", hover="#F3F7FE",
             ok="#0F9D58", ok_soft="#E8F7EE", track_off="#C3CEDE")
DARK = dict(bg="#0F1319", card="#171C24", surf="#1E2430", text="#E6EDF6", sub="#8FA0B5",
            line="#252D3A", accent="#5AA7FF", accent_hover="#7AB8FF", on_accent="#0B1B2E",
            soft="#17293F", btn="#1E2430", btnline="#2C3645", seg="#1A2029", hover="#1C2431",
            ok="#4ADE80", ok_soft="#122B1E", track_off="#3E4B5E")

F_TITLE = ("Segoe UI", 13, "bold")
F_TITLE_SUB = ("Segoe UI", 8)
F_UI = ("Segoe UI", 9)
F_NAME = ("Segoe UI", 10, "bold")
F_SUB = ("Segoe UI", 9)
F_ACT = ("Segoe UI", 9, "bold")

PREF_DIR = os.path.join(os.environ.get("APPDATA", ""), "Denizli Garaj")
PREF_FILE = os.path.join(PREF_DIR, "ui.json")


def exe_path() -> str:
    here = os.path.dirname(os.path.abspath(sys.executable if getattr(sys, "frozen", False) else __file__))
    for c in (os.path.join(here, "DenizliGaraj-USB.exe"),
              os.path.join(here, "..", "dist", "DenizliGaraj-USB.exe"),
              os.path.join(here, "..", "target", "release", "DenizliGaraj-USB.exe")):
        if os.path.isfile(c):
            return os.path.normpath(c)
    return "DenizliGaraj-USB.exe"


def system_is_dark() -> bool:
    try:
        import winreg
        k = winreg.OpenKey(winreg.HKEY_CURRENT_USER,
                           r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        v, _ = winreg.QueryValueEx(k, "AppsUseLightTheme")
        return int(v) == 0
    except Exception:
        return False


LOG_FILE = "DenizliGaraj-log.txt"


def desktop_dir():
    home = os.path.expanduser("~")
    for c in (os.path.join(home, "Desktop"), os.path.join(home, "OneDrive", "Desktop")):
        if os.path.isdir(c):
            return c
    return home


def applog(msg):
    """Masaüstündeki DenizliGaraj-log.txt dosyasına satır ekle (tanılama)."""
    try:
        path = os.path.join(desktop_dir(), LOG_FILE)
        if not getattr(applog, "_init", False):
            applog._init = True
            try:
                if os.path.exists(path) and os.path.getsize(path) > 2 * 1024 * 1024:
                    os.replace(path, path + ".old")
            except Exception:
                pass
        with open(path, "a", encoding="utf-8") as f:
            f.write(time.strftime("%Y-%m-%d %H:%M:%S ") + str(msg) + "\n")
    except Exception:
        pass


def load_pref() -> str:
    try:
        with open(PREF_FILE, encoding="utf-8") as f:
            t = json.load(f).get("theme", "sistem")
        return t if t in THEME_ORDER else "sistem"
    except Exception:
        return "sistem"


def save_pref(theme: str):
    try:
        os.makedirs(PREF_DIR, exist_ok=True)
        with open(PREF_FILE, "w", encoding="utf-8") as f:
            json.dump({"theme": theme}, f)
    except Exception:
        pass


def ver_tuple(v):
    try:
        return tuple(int(x) for x in str(v).lstrip("vV").split(".")[:3]) or (0,)
    except Exception:
        return (0,)


def latest_release(timeout=8):
    """GitHub'daki en son sürüm: (etiket, kurulum exe url'si) ya da (None, None).
    REST API kullanmaz (IP başına 60 istek/saat sınırı); /releases/latest → 302 Location → /releases/tag/<etiket>."""
    import urllib.error
    import urllib.request

    class _NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, req, fp, code, msg, headers, newurl):
            return None

    url = f"https://github.com/{GITHUB_REPO}/releases/latest"
    req = urllib.request.Request(url, headers={"User-Agent": "DenizliGaraj-USB/" + APP_VER})
    opener = urllib.request.build_opener(_NoRedirect)
    loc = ""
    try:
        with opener.open(req, timeout=timeout) as r:
            loc = r.geturl()
    except urllib.error.HTTPError as e:
        loc = str(e.headers.get("Location") or e.headers.get("location") or "")
    if "/releases/tag/" not in loc:
        return None, None
    tag = loc.split("/releases/tag/", 1)[1].split("?")[0].split("#")[0].strip("/")
    if not tag:
        return None, None
    asset = f"https://github.com/{GITHUB_REPO}/releases/download/{tag}/DenizliGaraj-USB-{tag.lstrip('vV')}.exe"
    return tag, asset


class Ctl:
    def __init__(self, addr=CTL_ADDR):
        self.addr = addr

    def request(self, obj: dict, timeout: float = 6.0) -> dict:
        with socket.create_connection(self.addr, timeout=timeout) as s:
            s.sendall((json.dumps(obj, ensure_ascii=False) + "\n").encode("utf-8"))
            buf = b""
            s.settimeout(timeout)
            while not buf.endswith(b"\n"):
                chunk = s.recv(65536)
                if not chunk:
                    break
                buf += chunk
        if not buf.strip():
            return {"ok": False, "error": "boş yanıt"}
        return json.loads(buf.decode("utf-8").splitlines()[0])

    def ping(self) -> bool:
        try:
            return bool(self.request({"cmd": "ping"}, 1.5).get("ok"))
        except Exception:
            return False


def ensure_daemon(ctl: Ctl) -> bool:
    if ctl.ping():
        return True
    subprocess.Popen([exe_path(), "daemon"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                     creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    for _ in range(40):
        time.sleep(0.15)
        if ctl.ping():
            return True
    return False


def build_icons():
    """Satır ikonları — 40 px, yuvarlatılmış renkli kare + beyaz glif (4x süper örnekleme)."""
    icons = {}
    try:
        from PIL import Image, ImageDraw, ImageTk
    except Exception:
        return icons
    SS = 4
    SZ = 40
    PAD = 8.0

    def cv():
        return Image.new("RGBA", (SZ * SS, SZ * SS), (0, 0, 0, 0))

    def out(im):
        return ImageTk.PhotoImage(im.resize((SZ, SZ), Image.LANCZOS))

    def X(v):
        return (PAD + v) * SS

    def L(d, pts, col, w):
        d.line([(X(x), X(y)) for x, y in pts], fill=col, width=max(1, int(w * SS)), joint="curve")

    W = (255, 255, 255, 255)

    im = cv(); d = ImageDraw.Draw(im)
    d.rounded_rectangle([0, 0, SZ * SS - 1, SZ * SS - 1], radius=12 * SS, fill=(37, 99, 235, 255))
    L(d, [(12, 4), (12, 20)], W, 2.0)
    L(d, [(12, 4), (17, 8)], W, 2.0)
    L(d, [(17, 8), (12, 12)], W, 2.0)
    L(d, [(12, 12), (17, 16)], W, 2.0)
    L(d, [(17, 16), (12, 20)], W, 2.0)
    icons["bt"] = out(im)

    im = cv(); d = ImageDraw.Draw(im)
    d.rounded_rectangle([0, 0, SZ * SS - 1, SZ * SS - 1], radius=12 * SS, fill=(124, 58, 237, 255))
    lw = int(SS * 1.6)
    d.rounded_rectangle([X(1.5), X(6.5), X(17.5), X(15.5)], radius=int(X(2.2)), outline=W, width=lw)
    for rx in (4.0, 7.5, 11.0, 14.5):
        d.rectangle([X(rx), X(8.6), X(rx + 1.6), X(10.2)], fill=W)
    d.rectangle([X(6.5), X(12.0), X(12.5), X(13.2)], fill=W)
    d.rounded_rectangle([X(18.0), X(6.5), X(22.8), X(19.0)], radius=int(X(2.4)), outline=W, width=lw)
    L(d, [(20.4, 9.4), (20.4, 12.2)], W, 1.4)
    icons["hid"] = out(im)

    im = cv(); d = ImageDraw.Draw(im)
    d.rounded_rectangle([0, 0, SZ * SS - 1, SZ * SS - 1], radius=12 * SS, fill=(13, 148, 136, 255))
    L(d, [(12, 6.0), (12, 19.0)], W, 2.0)
    L(d, [(12, 11.0), (7.4, 9.2)], W, 1.9)
    L(d, [(12, 13.4), (16.6, 11.6)], W, 1.9)
    d.polygon([(X(12), X(4.2)), (X(9.5), X(7.8)), (X(14.5), X(7.8))], fill=W)
    d.ellipse([X(4.8), X(6.4), X(9.0), X(10.6)], fill=W)
    d.rectangle([X(15.4), X(8.4), X(19.4), X(12.4)], fill=W)
    d.ellipse([X(10.0), X(17.4), X(14.0), X(21.4)], fill=W)
    icons["usb"] = out(im)
    return icons


def round_rect(cv, x1, y1, x2, y2, r, **kw):
    """Canvas'ta yuvarlatılmış dikdörtgen (smooth polygon)."""
    r = max(0, min(r, (x2 - x1) / 2, (y2 - y1) / 2))
    pts = [x1 + r, y1, x2 - r, y1, x2, y1, x2, y1 + r, x2, y2 - r, x2, y2,
           x2 - r, y2, x1 + r, y2, x1, y2, x1, y2 - r, x1, y1 + r, x1, y1]
    return cv.create_polygon(pts, smooth=True, **kw)


from tkinter import font as tkfont  # noqa: E402


class PillButton(tk.Canvas):
    """Yuvarlatılmış (hap biçimli) düğme — Canvas üzerine çizilir; hover/aktif durumları vardır."""

    def __init__(self, parent, text, command=None, T=None, kind="outline", icon=None,
                 font=None, padx=14, pady=6, height=None):
        try:
            pbg = parent.cget("bg")
        except Exception:
            pbg = T["bg"] if T else "#FFFFFF"
        super().__init__(parent, bg=pbg, highlightthickness=0, bd=0, cursor="hand2")
        self.T = T or LIGHT
        self.kind = kind
        self.command = command
        self._text = text
        self._icon = icon
        self._font = font or F_UI
        self._padx = padx
        self._pady = pady
        f = tkfont.Font(font=self._font)
        txt = ((icon + " ") if icon else "") + text
        self._pw = f.measure(txt) + padx * 2
        self._ph = height or max(28, f.metrics("linespace") + pady * 2)
        self.configure(width=self._pw, height=self._ph)
        self._enabled = True
        self._phover = False
        self._paint()
        self.bind("<Button-1>", self._click)
        self.bind("<Enter>", lambda e: self._set_hover(True))
        self.bind("<Leave>", lambda e: self._set_hover(False))

    def _colors(self):
        T = self.T
        k = self.kind
        if k == "primary":
            return (T["accent_hover"] if self._phover else T["accent"]), T["on_accent"], None
        if k == "soft":
            return (T["accent_hover"] if self._phover else T["soft"]), (T["on_accent"] if self._phover else T["accent"]), None
        if k == "tab_on":
            return T["soft"], T["accent"], None
        if k == "tab_off":
            return (T["hover"] if self._phover else T["seg"]), (T["text"] if self._phover else T["sub"]), None
        if k == "ghost":
            return (T["hover"] if self._phover else T["bg"]), (T["accent"] if self._phover else T["text"]), None
        # outline (varsayılan)
        return (T["hover"] if self._phover else T["btn"]), T["text"], T["btnline"]

    def _paint(self):
        self.delete("all")
        fill, fg, outline = self._colors()
        r = self._ph / 2
        if outline:
            round_rect(self, 1, 1, self._pw - 1, self._ph - 1, r - 1, fill=fill, outline=outline, width=1)
        else:
            round_rect(self, 0, 0, self._pw, self._ph, r, fill=fill, outline=fill)
        txt = ((self._icon + "  ") if self._icon else "") + self._text
        self.create_text(self._pw / 2, self._ph / 2 + 1, text=txt, font=self._font, fill=fg)

    def _set_hover(self, v):
        if self._phover != v:
            self._phover = v
            self._paint()

    def _click(self, _e=None):
        if self._enabled and self.command:
            self.command()

    def set_text(self, text):
        if text != self._text:
            self._text = text
            f = tkfont.Font(font=self._font)
            txt = ((self._icon + " ") if self._icon else "") + text
            self._pw = f.measure(txt) + self._padx * 2
            self.configure(width=self._pw)
            self._paint()


class Toggle(tk.Canvas):
    """Modern aç/kapat anahtarı + etiket."""

    def __init__(self, parent, text, variable, command=None, T=None):
        super().__init__(parent, bg=parent.cget("bg"), highlightthickness=0, bd=0, cursor="hand2")
        self.T = T or LIGHT
        self.var = variable
        self.command = command
        self._text = text
        f = tkfont.Font(font=F_UI)
        self._tw, self._th = 34, 18
        self._pw = self._tw + 8 + f.measure(text)
        self._ph = max(self._th, f.metrics("linespace"))
        self.configure(width=self._pw, height=self._ph)
        self.bind("<Button-1>", lambda e: self._click())
        self._paint()

    def _paint(self):
        self.delete("all")
        T = self.T
        on = bool(self.var.get())
        y0 = (self._ph - self._th) / 2
        track = T["accent"] if on else T["track_off"]
        round_rect(self, 1, y0, self._tw - 1, y0 + self._th, self._th / 2, fill=track, outline=track)
        kr = self._th - 6
        kx = (self._tw - kr - 3) if on else 3
        self.create_oval(kx, y0 + 3, kx + kr, y0 + 3 + kr, fill="#FFFFFF", outline="#FFFFFF")
        self.create_text(self._tw + 8, self._ph / 2 + 1, text=self._text, font=F_UI,
                         fill=T["text"], anchor="w")

    def _click(self):
        self.var.set(not self.var.get())
        self._paint()
        if self.command:
            self.command()


# ───────────────────────────── diyaloglar ─────────────────────────────
def bordered_btn(parent, text, cmd, T, primary=False, font=None):
    return PillButton(parent, text, cmd, T, kind="primary" if primary else "outline", font=font)


class BaseDialog(tk.Toplevel):
    def __init__(self, parent, title, w, h, T):
        super().__init__(parent)
        self.T = T
        self.title(title)
        self.resizable(False, False)
        self.configure(bg=T["bg"])
        self.result = None
        self.transient(parent)
        self.grab_set()
        sw, sh = parent.winfo_screenwidth(), parent.winfo_screenheight()
        self.geometry(f"{w}x{h}+{(sw - w) // 2}+{(sh - h) // 2 - 40}")

    def buttons(self, ok_text="Tamam", cancel_text="İptal"):
        bar = tk.Frame(self, bg=self.T["bg"])
        bar.pack(side="bottom", fill="x", padx=14, pady=10)
        bordered_btn(bar, cancel_text, self.destroy, self.T).pack(side="right", padx=(6, 0))
        bordered_btn(bar, ok_text, self._ok, self.T, primary=True).pack(side="right")

    def _ok(self):
        self.destroy()

    def lbl(self, parent, text, **kw):
        return tk.Label(parent, text=text, font=F_UI, bg=self.T["bg"], fg=self.T["text"], **kw)

    def ent(self, parent, width=30, show=None):
        return tk.Entry(parent, width=width, font=F_UI, bg=self.T["surf"], fg=self.T["text"],
                        insertbackground=self.T["text"], relief="flat",
                        highlightthickness=1, highlightbackground=self.T["btnline"],
                        highlightcolor=self.T["accent"], show=show or "")


class ShareDialog(BaseDialog):
    """Paylaşım seçenekleri: açıklama, port, sıkıştırma, şifreleme, parola."""

    def __init__(self, parent, busid, dev_name, T):
        super().__init__(parent, "Paylaşım Seçenekleri", 420, 350, T)
        body = tk.Frame(self, bg=T["bg"])
        body.pack(fill="both", expand=True, padx=14, pady=12)
        tk.Label(body, text=dev_name or busid, font=("Segoe UI", 10, "bold"), bg=T["bg"], fg=T["text"]).grid(
            row=0, column=0, columnspan=2, sticky="w", pady=(0, 8))
        self.lbl(body, "Açıklama:").grid(row=1, column=0, sticky="w", pady=3)
        self.e_desc = self.ent(body, 32); self.e_desc.grid(row=1, column=1, sticky="we", pady=3)
        self.lbl(body, "Port:").grid(row=2, column=0, sticky="w", pady=3)
        self.e_port = self.ent(body, 10); self.e_port.insert(0, "3777"); self.e_port.grid(row=2, column=1, sticky="w", pady=3)
        self.lbl(body, "Sıkıştırma:").grid(row=3, column=0, sticky="w", pady=3)
        self.var_comp = tk.StringVar(value="Yok")
        self.cmb = tk.OptionMenu(body, self.var_comp, "Yok", "En hızlı (LZ4)", "En küçük (Zlib)")
        self.cmb.configure(font=F_UI, bg=T["btn"], fg=T["text"], highlightthickness=0, bd=0, width=24)
        self.cmb.grid(row=3, column=1, sticky="w", pady=3)
        self.v_crypt = tk.BooleanVar(value=True)
        tk.Checkbutton(body, text="Şifreleme", variable=self.v_crypt, font=F_UI, bg=T["bg"], fg=T["text"],
                       activebackground=T["bg"], activeforeground=T["text"], selectcolor=T["surf"]).grid(
            row=4, column=0, columnspan=2, sticky="w", pady=(6, 2))
        self.v_auth = tk.BooleanVar(value=False)
        tk.Checkbutton(body, text="Parola ile koru", variable=self.v_auth, font=F_UI, bg=T["bg"], fg=T["text"],
                       activebackground=T["bg"], activeforeground=T["text"], selectcolor=T["surf"],
                       command=self._toggle).grid(row=5, column=0, columnspan=2, sticky="w", pady=(4, 2))
        self.lbl(body, "Parola:").grid(row=6, column=0, sticky="w", pady=2)
        self.e_pw = self.ent(body, 24, show="*"); self.e_pw.configure(state="disabled"); self.e_pw.grid(row=6, column=1, sticky="w", pady=2)
        self.lbl(body, "Tekrar:").grid(row=7, column=0, sticky="w", pady=2)
        self.e_pw2 = self.ent(body, 24, show="*"); self.e_pw2.configure(state="disabled"); self.e_pw2.grid(row=7, column=1, sticky="w", pady=2)
        self.busid = busid
        self.buttons("Paylaş")

    def _toggle(self):
        st = "normal" if self.v_auth.get() else "disabled"
        self.e_pw.configure(state=st); self.e_pw2.configure(state=st)

    def _ok(self):
        try:
            port = int(self.e_port.get().strip())
        except ValueError:
            messagebox.showerror("Paylaşım Seçenekleri", "TCP portu 1000–65535 arasında olmalı.", parent=self); return
        if not (1000 <= port <= 65535):
            messagebox.showerror("Paylaşım Seçenekleri", "TCP portu 1000–65535 arasında olmalı.", parent=self); return
        pw = ""
        if self.v_auth.get():
            pw = self.e_pw.get()
            if not pw:
                messagebox.showerror("Paylaşım Seçenekleri", "Parola alanı boş olamaz.", parent=self); return
            if pw != self.e_pw2.get():
                messagebox.showerror("Paylaşım Seçenekleri", "Parola ve tekrarı uyuşmuyor.", parent=self); return
        comp = {"Yok": 0, "En hızlı (LZ4)": 1, "En küçük (Zlib)": 2}.get(self.var_comp.get(), 0)
        self.result = {"busid": self.busid, "port": port, "desc": self.e_desc.get().strip(),
                       "password": pw, "crypt": bool(self.v_crypt.get()), "compress": comp}
        self.destroy()


class AddServerDialog(BaseDialog):
    def __init__(self, parent, T):
        super().__init__(parent, "Sunucu Ekle", 420, 150, T)
        body = tk.Frame(self, bg=T["bg"]); body.pack(fill="both", expand=True, padx=14, pady=12)
        self.lbl(body, "Uzak bilgisayarın IP adresi veya bilgisayar adı:").pack(anchor="w")
        self.e_host = self.ent(body, 34); self.e_host.pack(fill="x", pady=(6, 0))
        self.e_host.bind("<Return>", lambda e: self._ok()); self.e_host.focus_set()
        self.buttons("Ekle")

    def _ok(self):
        host = self.e_host.get().strip()
        if not host:
            messagebox.showerror("Sunucu Ekle", "IP adresi veya bilgisayar adı boş olamaz.", parent=self); return
        self.result = {"host": host}; self.destroy()


class AboutDialog(BaseDialog):
    def __init__(self, parent, ver, T):
        super().__init__(parent, "Hakkında", 380, 190, T)
        body = tk.Frame(self, bg=T["bg"]); body.pack(fill="both", expand=True, padx=14, pady=12)
        tk.Label(body, text=f"{APP_NAME} {ver}", font=("Segoe UI", 11, "bold"), bg=T["bg"], fg=T["text"]).pack(anchor="w")
        for line in ("USB cihazlarını ağ üzerinden paylaşır.", "Sürücü: usbgate.sys · servis: DenizliGarajUSB",
                     "Açık kaynak (MIT) · aktivasyon yok"):
            self.lbl(body, line).pack(anchor="w", pady=(4, 0))
        self.buttons("Tamam", "Kapat")


# ───────────────────────────── ana pencere (B — sade) ─────────────────────────────
class GateApp(tk.Tk):
    def __init__(self, demo=False):
        super().__init__()
        self.title(TITLE)
        self._set_icon()
        self.geometry("1100x700")
        self.minsize(860, 520)
        self.demo = demo
        self.ctl = Ctl()
        self.state = {}
        self.icons = build_icons()
        self.view = "local"
        self.only_shared = tk.BooleanVar(value=False)
        self.theme_pref = load_pref()
        self.log_lines = []
        self._cur_scheme = None
        applog(f"=== başlatıldı · sürüm v{APP_VER} · bilgisayar={os.environ.get('COMPUTERNAME', '')} · kullanıcı={os.environ.get('USERNAME', '')} ===")
        self.rebuild()
        self.bind("<F5>", lambda e: self.refresh())
        if self.demo:
            self.load_demo()
            self.render()
        else:
            if ensure_daemon(self.ctl):
                self.log("servise bağlandı (127.0.0.1:15476)")
            self.refresh()
            self.after(3000, self._tick)
            self.after(2500, self._auto_update_check)
        self.after(2000, self._theme_poll)

    def _set_icon(self):
        cands = []
        if getattr(sys, "frozen", False):
            cands.append(os.path.join(getattr(sys, "_MEIPASS", ""), "app.ico"))
        cands.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "assets", "app.ico"))
        for c in cands:
            if os.path.isfile(c):
                try:
                    self.iconbitmap(c)
                    return
                except Exception:
                    pass

    def log(self, msg):
        self.log_lines.append(time.strftime("%H:%M:%S ") + msg)

    # ---------- tema ----------
    def _eff_scheme(self):
        if self.theme_pref == "acik":
            return "light"
        if self.theme_pref == "koyu":
            return "dark"
        return "dark" if system_is_dark() else "light"

    def rebuild(self):
        scheme = self._eff_scheme()
        self._cur_scheme = scheme
        self.T = LIGHT if scheme == "light" else DARK
        for w in self.winfo_children():
            w.destroy()
        self.configure(bg=self.T["bg"])
        self._render_sig = None
        self._build_header()
        self._build_toolbar()
        self._build_status()
        self._build_list()
        self.render()
        self.update_idletasks()
        self._dwm_chrome()

    def _dwm_chrome(self):
        try:
            import ctypes
            hwnd = ctypes.windll.user32.GetParent(self.winfo_id())
            dark = ctypes.c_int(1 if self._cur_scheme == "dark" else 0)
            for attr in (20, 19):
                ctypes.windll.dwmapi.DwmSetWindowAttribute(hwnd, attr, ctypes.byref(dark), ctypes.sizeof(dark))
        except Exception:
            pass

    def cycle_theme(self):
        i = THEME_ORDER.index(self.theme_pref)
        self.theme_pref = THEME_ORDER[(i + 1) % len(THEME_ORDER)]
        save_pref(self.theme_pref)
        self.rebuild()

    def _theme_poll(self):
        if self.theme_pref == "sistem" and self._eff_scheme() != self._cur_scheme:
            self.rebuild()
        self.after(2000, self._theme_poll)

    # ---------- üst ----------
    def _ico_path(self):
        cands = []
        if getattr(sys, "frozen", False):
            cands.append(os.path.join(getattr(sys, "_MEIPASS", ""), "app.ico"))
        cands.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "assets", "app.ico"))
        for c in cands:
            if os.path.isfile(c):
                return c
        return None

    def _build_header(self):
        T = self.T
        hd = tk.Frame(self, bg=T["bg"])
        hd.pack(fill="x")
        try:
            from PIL import Image, ImageTk
            ico = self._ico_path()
            if ico:
                im = Image.open(ico).convert("RGBA").resize((30, 30), Image.LANCZOS)
                self._logo_img = ImageTk.PhotoImage(im)
                tk.Label(hd, image=self._logo_img, bg=T["bg"], bd=0).pack(side="left", padx=(20, 12), pady=12)
        except Exception:
            pass
        tf = tk.Frame(hd, bg=T["bg"])
        tf.pack(side="left", pady=9)
        tk.Label(tf, text=TITLE, font=F_TITLE, bg=T["bg"], fg=T["text"]).pack(anchor="w")
        tk.Label(tf, text=f"Sürüm {APP_VER} · USB cihaz paylaşımı", font=F_TITLE_SUB,
                 bg=T["bg"], fg=T["sub"]).pack(anchor="w")
        PillButton(hd, "Tema: " + THEME_LABELS[self.theme_pref], self.cycle_theme, T,
                   kind="outline", icon="\u25D0").pack(side="right", padx=20, pady=14)
        tk.Frame(self, bg=T["line"], height=1).pack(fill="x")

    def _build_toolbar(self):
        T = self.T
        tb = tk.Frame(self, bg=T["bg"])
        tb.pack(fill="x", padx=20, pady=(12, 12))
        self.seg_btns = {}
        for k, lab in (("local", T_LOCAL), ("remote", T_REMOTE)):
            active = self.view == k
            b = PillButton(tb, lab, (lambda k=k: self.set_view(k)), T,
                           kind="tab_on" if active else "tab_off", padx=20, pady=6)
            b.pack(side="left", padx=(0, 4))
            self.seg_btns[k] = b
        PillButton(tb, T_ADD_SERVER, self.on_add_server, T, kind="outline",
                   font=F_ACT).pack(side="left", padx=(14, 0))
        self.tgl = Toggle(tb, T_ONLY_SHARED, self.only_shared, self.render, T)
        self.tgl.pack(side="left", padx=(16, 0))
        PillButton(tb, T_REFRESH, self.refresh, T, kind="ghost", icon="\u27F3").pack(side="right")
        tk.Frame(self, bg=T["line"], height=1).pack(fill="x")

    def _build_status(self):
        T = self.T
        st = tk.Frame(self, bg=T["bg"])
        st.pack(side="bottom", fill="x")
        row = tk.Frame(st, bg=T["bg"])
        row.pack(fill="x")
        self.lbl_status = tk.Label(row, text="", font=F_SUB, bg=T["bg"], fg=T["sub"])
        self.lbl_status.pack(side="left", padx=20, pady=8)
        about = PillButton(row, "Hakkında", self.on_about, T, kind="outline", padx=12, pady=3, font=F_SUB)
        about.pack(side="right", padx=(0, 12), pady=5)
        upd = PillButton(row, "Güncelle", self.on_check_update, T, kind="outline", padx=12, pady=3, font=F_SUB)
        upd.pack(side="right", pady=5)

    def _build_list(self):
        T = self.T
        wrap = tk.Frame(self, bg=T["bg"])
        wrap.pack(fill="both", expand=True)
        wrap.grid_rowconfigure(0, weight=1)
        wrap.grid_columnconfigure(0, weight=1)
        self.canvas = tk.Canvas(wrap, bg=T["bg"], highlightthickness=0, bd=0)
        self.canvas.grid(row=0, column=0, sticky="nsew")
        from tkinter import ttk
        self.vbar = ttk.Scrollbar(wrap, orient="vertical", command=self.canvas.yview)
        self.vbar.grid(row=0, column=1, sticky="ns")
        self.vbar.grid_remove()
        self.canvas.configure(yscrollcommand=self.vbar.set)
        self.list_frame = tk.Frame(self.canvas, bg=T["card"])
        self.win_item = self.canvas.create_window((20, 12), window=self.list_frame, anchor="nw")
        self.list_frame.bind("<Configure>", self._on_list_conf)

        def _resize(ev):
            self.canvas.itemconfigure(self.win_item, width=max(120, ev.width - 40))
            self._on_list_conf()
        self.canvas.bind("<Configure>", _resize)

    def _on_list_conf(self, ev=None):
        try:
            h = max(self.list_frame.winfo_reqheight(), self.canvas.winfo_height() - 24)
            self.canvas.itemconfigure(self.win_item, height=h)
        except Exception:
            pass
        self.canvas.configure(scrollregion=self.canvas.bbox("all"))
        try:
            need = self.list_frame.winfo_reqheight() > self.canvas.winfo_height() + 1
        except Exception:
            need = False
        if need:
            self.vbar.grid()
        else:
            self.vbar.grid_remove()

    # ---------- veri ----------
    def set_view(self, v):
        if self.view != v:
            self.view = v
            self.rebuild()

    def _tick(self):
        if not self.demo:
            self.refresh()
            self.sync_logs()
        self.after(3000, self._tick)

    def sync_logs(self):
        """Servis (daemon) günlüğünün yeni satırlarını masaüstü günlüğüne yaz."""
        if self.demo:
            return
        try:
            r = self.ctl.request({"cmd": "logs"}, 3.0)
        except Exception:
            return
        lines = r.get("logs", []) if isinstance(r, dict) else []
        n = getattr(self, "_log_n", 0)
        if len(lines) < n:
            n = 0
        for ln in lines[n:]:
            applog("servis: " + str(ln))
        self._log_n = len(lines)

    def _log_state(self, st):
        try:
            sig = (
                tuple(sorted((str(s.get("busid")), s.get("port")) for s in st.get("shares", []))),
                tuple(sorted((str(r.get("host")), bool(r.get("alive")), str(r.get("error", "")))
                             for r in st.get("remotes", []))),
                tuple(sorted((str(sv.get("host")), bool(sv.get("online")), len(sv.get("shares", [])))
                             for sv in st.get("servers", []))),
            )
            if getattr(self, "_last_sig", None) != sig:
                self._last_sig = sig
                applog(f"durum: {sig}")
        except Exception:
            pass

    def refresh(self):
        if self.demo:
            return
        try:
            st = self.ctl.request({"cmd": "refresh"}, 5.0)
        except Exception as e:
            self.log(f"yenileme hatası: {e}")
            return
        if not st.get("ok"):
            self.log(f"hata: {st.get('error')}")
            return
        self.state = st
        self._log_state(st)
        self.render()

    def _send(self, cmd, args=None, ok_msg=""):
        """Komutu arka plan iş parçacığında gönder: paylaşım/sürücü işlemleri saniyeler sürebilir,
        ana pencere donmasın (eski sürüm komut yanıtını beklerken arayüz kilitleniyordu)."""
        if self.demo:
            self.log(f"[demo] {cmd}: {args}")
            return
        req = {"cmd": cmd}
        req.update(args or {})
        applog(f"komut → {json.dumps(req, ensure_ascii=False)[:300]}")
        threading.Thread(target=self._send_worker, args=(cmd, req, ok_msg), daemon=True).start()

    def _send_worker(self, cmd, req, ok_msg):
        try:
            r = self.ctl.request(req, 120.0)
            err = None
        except Exception as e:
            r, err = None, str(e)
        self.after(0, lambda: self._send_done(cmd, ok_msg, r, err))

    def _send_done(self, cmd, ok_msg, r, err):
        if err is not None:
            applog(f"komut HATA ({cmd}): servise ulaşılamadı: {err}")
            messagebox.showerror(TITLE, f"Servise ulaşılamadı: {err}", parent=self)
            return
        if not r.get("ok"):
            applog(f"komut REDDEDİLDİ ({cmd}): {r.get('error')}")
            messagebox.showerror(TITLE, str(r.get("error", "bilinmeyen hata")), parent=self)
            self.log(f"{cmd}: {r.get('error')}")
            return
        applog(f"komut OK ({cmd})")
        self.log(ok_msg)
        self.state = r
        self._log_state(r)
        self.render()

    # ---------- liste ----------
    def _clear(self):
        for w in self.list_frame.winfo_children():
            w.destroy()

    def _row(self, icon, name, sub, action=None, action_cmd=None, menu=None, sub_color=None, primary=True, row_bg=None):
        T = self.T
        RB = row_bg or T["card"]
        fr = tk.Frame(self.list_frame, bg=RB, height=68)
        fr.pack(fill="x")
        fr.pack_propagate(False)
        parts = [fr]
        ico = tk.Label(fr, image=self.icons.get(icon), bg=RB, bd=0)
        ico.pack(side="left", padx=(18, 14))
        parts.append(ico)
        tf = tk.Frame(fr, bg=RB)
        tf.pack(side="left", fill="y")
        parts.append(tf)
        ln = tk.Label(tf, text=name, font=F_NAME, bg=RB, fg=T["text"])
        ln.pack(anchor="w", pady=(13, 0))
        parts.append(ln)
        ls = None
        if sub:
            ls = tk.Label(tf, text=sub, font=F_SUB, bg=RB, fg=sub_color or T["sub"])
            ls.pack(anchor="w", pady=(1, 0))
            parts.append(ls)
        if menu:
            dots = PillButton(fr, "\u22EF", None, T, kind="ghost", padx=9, pady=4,
                              font=("Segoe UI", 12, "bold"), height=30)
            dots.command = lambda w=dots, items=menu: self._menu_at(w, items)
            dots.pack(side="right", padx=(0, 12))
        if action:
            ab = PillButton(fr, action, action_cmd, T, kind="primary" if primary else "outline",
                            font=F_ACT, padx=14, pady=5)
            ab.pack(side="right", padx=(0, 8))
        tk.Frame(self.list_frame, bg=T["line"], height=1).pack(fill="x", padx=(72, 18))

        def _enter(_e=None):
            for w in parts:
                try:
                    w.configure(bg=T["hover"])
                except Exception:
                    pass

        def _leave(_e=None):
            for w in parts:
                try:
                    w.configure(bg=RB)
                except Exception:
                    pass

        for w in parts:
            w.bind("<Enter>", _enter)
            w.bind("<Leave>", _leave)

    def _menu_at(self, widget, items):
        m = tk.Menu(self, tearoff=0, bg=self.T["card"], fg=self.T["text"],
                    activebackground=self.T["soft"], activeforeground=self.T["text"],
                    bd=0, relief="flat")
        for label, cmd in items:
            m.add_command(label=label, command=cmd)
        try:
            m.tk_popup(widget.winfo_rootx(), widget.winfo_rooty() + widget.winfo_height() + 2)
        finally:
            m.grab_release()

    def _plan_local(self):
        shares = {s["busid"]: s for s in self.state.get("shares", [])}
        devs = [d for d in self.state.get("local", []) if not str(d.get("path", "")).startswith("gate-port-")]
        if self.only_shared.get():
            devs = [d for d in devs if d.get("busid") in shares]
        rows = []
        for d in devs:
            busid = str(d.get("busid", ""))
            sh = shares.get(busid)
            cls = str(d.get("cls", ""))
            sub = str(d.get("sub", ""))
            icon = "bt" if cls == "Bluetooth" else ("hid" if (cls == "HIDClass" or "klavye" in sub) else "usb")
            name = str(d.get("name", "") or d.get("short", ""))
            if sh:
                client = sh.get("client")
                stxt = f"Bağlı: {client}" if client else f"Paylaşılıyor · Port {sh.get('port', '')}"
                menu = [("Paylaşımı durdur", lambda b=busid: self._send("unshare", {"busid": b}, "paylaşım durduruldu")),
                        ("Paylaşım seçenekleri…", lambda b=busid: self.on_share_options(b))]
                rows.append(dict(icon=icon, name=name, sub=stxt, action=T_STOP,
                                 action_cmd=(lambda b=busid: self._send("unshare", {"busid": b}, "paylaşım durduruldu")),
                                 menu=menu, sub_color=self.T["ok"], primary=False, row_bg=self.T["ok_soft"]))
            else:
                menu = [("Paylaş", lambda b=busid: self._send("share", {"busid": b, "crypt": True}, "paylaşım istendi")),
                        ("Paylaşım seçenekleri…", lambda b=busid: self.on_share_options(b))]
                rows.append(dict(icon=icon, name=name, sub=sub, action=T_SHARE,
                                 action_cmd=(lambda b=busid: self._send("share", {"busid": b, "crypt": True}, "paylaşım istendi")),
                                 menu=menu, sub_color=None, primary=True))
        status = f"{len(devs)} cihaz · {len(shares)} paylaşım açık"
        return rows, status

    def _plan_remote(self):
        rem_by_host = {str(r.get("host", "")): r for r in self.state.get("remotes", [])}
        shown = set()
        n_conn = 0
        rows = []
        servers = self.state.get("servers", [])
        for sv in servers:
            host = str(sv.get("host", ""))
            online = bool(sv.get("online"))
            shs = sv.get("shares", []) if online else []
            if not shs:
                stxt = "Çevrimiçi — paylaşılan cihaz yok" if online else "Çevrimdışı ya da paylaşım yok"
                rows.append(dict(icon="usb", name=host, sub=stxt, action=None, action_cmd=None,
                                 menu=[("Yenile", self.refresh),
                                       ("Sunucuyu kaldır", lambda h=host: self._send("remove_server", {"host": h}, "sunucu kaldırıldı"))],
                                 sub_color=None, primary=False))
                continue
            for sh in shs:
                try:
                    port = int(sh.get("port", 0) or 0)
                except Exception:
                    port = 0
                key = f"{host}:{port}"
                shown.add(key)
                rr = rem_by_host.get(key)
                alive = bool(rr.get("alive")) if rr else False
                if alive:
                    n_conn += 1
                name = str(sh.get("name", "") or sh.get("busid", ""))
                if rr is not None and not alive:
                    err = " ".join(str(rr.get("error", "") or "").split())
                    if "USBGATE" in err and "açılamadı" in err:
                        err = "sürücü yüklenmemiş (usbgate.sys) — ayrıntı günlükte"
                    stxt = f"{host} · Port {port} · bağlanıyor…" + (f" · {err[:110]}" if err else "")
                else:
                    stxt = f"{host} · Port {port}" + (" · bağlı" if alive else "")
                crypt = bool(sh.get("crypt", True))
                if rr is not None:
                    act = T_DISCONNECT
                    cmd = (lambda k=key: self._send("disconnect", {"key": k}, "bağlantı kesildi"))
                    primary = False
                else:
                    act = T_CONNECT
                    cmd = (lambda k=key, c=crypt: self._send("add_remote", {"host": k, "crypt": c}, "bağlantı istendi"))
                    primary = True
                menu = [("Bağlan", lambda k=key, c=crypt: self._send("add_remote", {"host": k, "crypt": c}, "bağlantı istendi")),
                        ("Parolayla bağlan…", lambda k=key, c=crypt: self.on_connect_pw(k, c)),
                        ("Bağlantıyı kes", lambda k=key: self._send("disconnect", {"key": k}, "bağlantı kesildi")),
                        ("Sunucuyu kaldır", lambda h=host: self._send("remove_server", {"host": h}, "sunucu kaldırıldı"))]
                rows.append(dict(icon="usb", name=name, sub=stxt, action=act, action_cmd=cmd, menu=menu,
                                 sub_color=(self.T["ok"] if alive else (self.T["accent"] if rr is not None else None)),
                                 primary=primary))
        for k, r in rem_by_host.items():
            if k in shown:
                continue
            alive = bool(r.get("alive"))
            if alive:
                n_conn += 1
            rows.append(dict(icon="usb", name=str(r.get("host", "")), sub="Bağlı" if alive else "Bağlanıyor…",
                             action=T_DISCONNECT,
                             action_cmd=(lambda kk=k: self._send("disconnect", {"key": kk}, "bağlantı kesildi")),
                             menu=[("Bağlantıyı kes", lambda kk=k: self._send("disconnect", {"key": kk}, "bağlantı kesildi"))],
                             sub_color=None, primary=False))
        status = f"{len(servers)} sunucu · {n_conn} bağlantı"
        return rows, status

    def render(self):
        """Listeyi çizer — içerik değişmediyse YENİDEN ÇİZMEZ (titreme önlenir)."""
        if self.view == "local":
            rows, status = self._plan_local()
        else:
            rows, status = self._plan_remote()
        sig = (self.view, bool(self.only_shared.get()),
               tuple((r.get("icon"), r.get("name"), r.get("sub") or "", r.get("action") or "",
                      bool(r.get("primary")), tuple(m[0] for m in (r.get("menu") or [])))
                     for r in rows), status)
        if sig == getattr(self, "_render_sig", None) and self.list_frame.winfo_children():
            self.lbl_status.configure(text=status)
            return
        self._render_sig = sig
        self._clear()
        for r in rows:
            self._row(**r)
        self.lbl_status.configure(text=status)
        self.update_idletasks()
        self._on_list_conf()

    # ---------- eylemler ----------
    def on_share_options(self, busid):
        d = next((x for x in self.state.get("local", []) if x.get("busid") == busid), {})
        dlg = ShareDialog(self, busid, str(d.get("name", "")), self.T)
        self.wait_window(dlg)
        if dlg.result:
            self._send("share", dlg.result, "paylaşım istendi")

    def on_add_server(self):
        dlg = AddServerDialog(self, self.T)
        self.wait_window(dlg)
        if dlg.result:
            self._send("add_server", {"host": dlg.result["host"]}, "sunucu eklendi")

    def on_connect_pw(self, key, crypt):
        pw = simpledialog.askstring("Parolayla bağlan", "Parola:", show="*", parent=self)
        if pw:
            self._send("add_remote", {"host": key, "password": pw, "crypt": crypt}, "bağlantı istendi")

    def on_about(self):
        dlg = AboutDialog(self, APP_VER, self.T)
        self.wait_window(dlg)

    # ---------- otomatik güncelleme (GitHub releases) ----------
    def _ulog(self, msg):
        applog("güncelleme: " + str(msg))

    def _auto_update_check(self):
        if not self.demo:
            threading.Thread(target=self._update_flow, args=(False,), daemon=True).start()

    def on_check_update(self):
        threading.Thread(target=self._update_flow, args=(True,), daemon=True).start()

    def _update_flow(self, manual):
        try:
            tag, url = latest_release()
        except Exception as e:
            if manual:
                self.after(0, lambda: messagebox.showinfo(TITLE, f"Güncelleme denetlenemedi: {e}", parent=self))
            return
        if not tag:
            if manual:
                self.after(0, lambda: messagebox.showinfo(TITLE, "Yayınlanmış sürüm bulunamadı.", parent=self))
            return
        self._ulog(f"denetim: son={tag} kurulu=v{APP_VER}")
        if ver_tuple(tag) <= ver_tuple(APP_VER):
            if manual:
                self.after(0, lambda: messagebox.showinfo(TITLE, f"Yazılım güncel (v{APP_VER}).", parent=self))
            return
        if not url:
            if manual:
                self.after(0, lambda: messagebox.showinfo(TITLE, f"Yeni sürüm {tag} var ama kurulum dosyası bulunamadı.", parent=self))
            return
        self.after(0, lambda: self._install_update(tag, url))

    def _install_update(self, tag, url):
        import urllib.request
        dst = os.path.join(os.environ.get("TEMP", "."), f"DenizliGaraj-USB-{tag}.exe")
        box = tk.Toplevel(self)
        box.title("Güncelleme")
        box.configure(bg=self.T["bg"])
        box.resizable(False, False)
        box.transient(self)
        lbl = tk.Label(box, text=f"Yeni sürüm {tag} indiriliyor…", font=F_UI, bg=self.T["bg"], fg=self.T["text"])
        lbl.pack(padx=24, pady=18)
        box.update()
        try:
            req = urllib.request.Request(url, headers={"User-Agent": "DenizliGaraj-USB/" + APP_VER})
            with urllib.request.urlopen(req, timeout=120) as r, open(dst, "wb") as f:
                total = int(r.headers.get("Content-Length") or 0)
                done = 0
                while True:
                    chunk = r.read(262144)
                    if not chunk:
                        break
                    f.write(chunk)
                    done += len(chunk)
                    if total:
                        lbl.configure(text=f"Yeni sürüm {tag} indiriliyor… %{done * 100 // total}")
                        box.update()
        except Exception as e:
            box.destroy()
            messagebox.showerror(TITLE, f"Güncelleme indirilemedi: {e}", parent=self)
            return
        box.destroy()
        self._ulog(f"indirildi: {dst}")
        gui = os.path.abspath(sys.executable if getattr(sys, "frozen", False) else
                              os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "dist", "DenizliGaraj-USB-GUI.exe"))
        # cmd "/wait" Inno'nun /SL5 yeniden-başlatmasını beklemez → PowerShell ile süreç bitişini bekle, sonra arayüzü aç
        ps1 = os.path.join(os.environ.get("TEMP", "."), "DenizliGaraj-update.ps1")
        with open(ps1, "w", encoding="utf-8-sig") as f:
            f.write(
                f"$inst = '{dst}'\n"
                f"$gui = '{gui}'\n"
                f"$nm = '{os.path.basename(dst)}'\n"
                "Start-Process -FilePath $inst -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART'\n"
                "Start-Sleep -Seconds 1\n"
                "$gone = 0\n"
                "for ($i = 0; $i -lt 300; $i++) {\n"
                "  Start-Sleep -Milliseconds 500\n"
                "  $p = Get-CimInstance Win32_Process | Where-Object { $_.Name -eq $nm -and $_.ExecutablePath -eq $inst }\n"
                "  if (-not $p) { $gone++ } else { $gone = 0 }\n"
                "  if ($gone -ge 3) { break }\n"
                "}\n"
                "Start-Sleep -Seconds 1\n"
                "Start-Process -FilePath $gui\n"
            )
        try:
            import ctypes
            is_admin = bool(ctypes.windll.shell32.IsUserAnAdmin())
        except Exception:
            is_admin = False
        try:
            if is_admin:
                self._ulog("yonetici: powershell baslatiliyor")
                subprocess.Popen(["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass",
                                  "-WindowStyle", "Hidden", "-File", ps1],
                                 creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
            else:
                self._ulog("yonetici degil: UAC ile powershell baslatiliyor")
                import ctypes
                rc = ctypes.windll.shell32.ShellExecuteW(
                    None, "runas", "powershell.exe",
                    f'-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "{ps1}"', None, 0)
                if rc <= 32:
                    messagebox.showinfo(TITLE, "Güncelleme için yönetici onayı gerekli (iptal edildi).", parent=self)
                    return
        finally:
            pass
        self.destroy()

    # ---------- demo ----------
    def load_demo(self):
        self.state = {
            "version": APP_VER,
            "local": [
                {"busid": "5&30ADEE44&0&1", "name": "Cambridge Silicon Radio, Ltd", "cls": "Bluetooth", "sub": "Kablosuz denetleyici", "hub": "RootHub#1"},
                {"busid": "5&30ADEE44&0&13", "name": "Dell Universal Receiver", "cls": "USB", "sub": "İnsan arayüzü cihazı (klavye)", "hub": "RootHub#1"},
                {"busid": "000001000000", "name": "USB 10/100/1000 LAN", "cls": "Net", "sub": "USB 2.0 hub", "hub": "USB2.0 Hub"},
                {"busid": "077E:0220", "name": "VAS5054", "cls": "USB", "sub": "SoftingVehicleInterface", "hub": "USB2.0 Hub"},
                {"busid": "4551152301011279F2ZC", "name": "ThinkPad USB 3.0 Ultra Dock", "cls": "USB", "sub": "USB 3.0 dock", "hub": "TP USB 3.0 Ultra Dock"},
            ],
            "shares": [{"busid": "000001000000", "port": 14218, "crypt": True}],
            "remotes": [],
            "servers": [{"host": "DENIZLI-GARAJ-P", "online": True,
                         "shares": [{"name": "VAS5054", "port": 14218, "crypt": True}]}],
        }
        self.render()


def main():
    demo = "--demo" in sys.argv
    app = GateApp(demo=demo)
    if "--remote" in sys.argv:
        app.set_view("remote")
    if "--screenshot" in sys.argv:
        app.update_idletasks()
        app.update()

        def shot():
            try:
                import ctypes
                from ctypes import wintypes
                from PIL import ImageGrab
                try:
                    app.attributes("-topmost", True)
                    app.lift()
                    app.update()
                    time.sleep(0.25)
                except Exception:
                    pass
                user32 = ctypes.windll.user32
                hwnd = user32.GetParent(app.winfo_id())
                rect = wintypes.RECT()
                user32.GetWindowRect(hwnd, ctypes.byref(rect))
                img = ImageGrab.grab(bbox=(rect.left, rect.top, rect.right, rect.bottom))
                out = os.path.join(os.getcwd(), "ekran.png")
                img.save(out)
                print("screenshot:", out, img.size)
            except Exception as e:
                print("screenshot error:", e)
            app.destroy()

        app.after(900, shot)
    app.mainloop()
    return 0


if __name__ == "__main__":
    sys.exit(main())
