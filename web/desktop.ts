// Desktop bridge for HowieBand (Tauri v2 + native Rust audio/MIDI/media backend)
// plus desktop mouse, scroll-wheel, trackpad, and keyboard ergonomics.
import { WebPlugin } from '@capacitor/core'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { MidiPlugin } from './midi-in'
import type { Inputs, StudioPlugin } from './studio'
import { clock, play, project, record, redo, rewind, seek, stop, ui, undo } from './store'
import { engine } from './engine'
import { gridLine, pps } from './screens/Timeline'
import { touchNote } from './packs/beats/song'

class DesktopStudio extends WebPlugin {
  private wired = false
  private wire() {
    if (this.wired) return
    this.wired = true
    const on = (ev: string, name: string) => { void listen(ev, e => this.notifyListeners(name, e.payload as object)) }
    on('studio:live', 'live')
    on('studio:state', 'state')
    on('studio:stream', 'stream')
    on('studio:inputs', 'inputs')
    on('studio:incoming', 'incoming')
    on('studio:picked', 'picked')
    on('studio:decoding', 'decoding')
    on('studio:saved', 'saved')
    window.studioFingers = {
      touch(track: string, note: number, vel: number) {
        void invoke('studio_touch', { track, note, vel }).catch(() => {})
        return true
      },
    }
  }
  async start(o: { mic: boolean; safe: boolean }) {
    this.wire()
    return invoke<{ reply: string; mic?: boolean; fault?: string }>('studio_start', { mic: o.mic, safe: o.safe })
  }
  async command(o: { json: string }) {
    this.wire()
    return invoke<{ reply: string }>('studio_command', { json: o.json })
  }
  async pickAudio(o?: { track?: true; late?: true }) {
    this.wire()
    return invoke<{ reply?: string; files?: { file: string; name: string }[]; cancelled?: boolean }>('studio_pick_audio', { track: !!o?.track })
  }
  async pickFiles() {
    this.wire()
    return invoke<{ files?: { file: string; name: string }[]; cancelled?: boolean }>('studio_pick_files')
  }
  async decode(o: { file: string }) {
    this.wire()
    return invoke<{ file: string; rate: number; channels: number; bits?: number }>('studio_decode', { file: o.file })
  }
  async share(o: { path: string; m4a?: boolean }) {
    this.wire()
    await invoke('studio_share', { path: o.path, m4a: !!o.m4a })
  }
  async inputs() {
    this.wire()
    return invoke<Inputs>('studio_inputs')
  }
  async setInput(o: { key: string }) {
    this.wire()
    return invoke<Inputs>('studio_set_input', { key: o.key })
  }
  async setChannel(o: { channel: number }) {
    this.wire()
    return invoke<Inputs>('studio_set_channel', { channel: o.channel })
  }
  async facts() {
    this.wire()
    return invoke<{ text: string }>('studio_facts')
  }
  async volume() { return { volume: 1 } }
  async haptic() {}
  async strip() {}
  async turn() {}
}

class DesktopMidi extends WebPlugin {
  private wired = false
  async open() {
    if (!this.wired) {
      this.wired = true
      void listen('midi:bytes', e => this.notifyListeners('bytes', e.payload as object))
      void listen('midi:keyboards', e => this.notifyListeners('keyboards', e.payload as object))
    }
    return invoke<{ list: { id: string; name: string }[] }>('midi_open')
  }
  async bluetooth() { return { found: false } }
}

export const desktopStudio = new DesktopStudio() as unknown as StudioPlugin
export const desktopMidi = new DesktopMidi() as unknown as MidiPlugin

// Two-octave QWERTY piano map (C3..E5) matching standard desktop DAW layouts.
const QWERTY_MIDI: Record<string, number> = {
  z: 48, s: 49, x: 50, d: 51, c: 52, v: 53, g: 54, b: 55, h: 56, n: 57, j: 58, m: 59,
  q: 60, '2': 61, w: 62, '3': 63, e: 64, r: 65, '5': 66, t: 67, '6': 68, y: 69, '7': 70, u: 71, i: 72,
}
// Drum pad row for drum tracks (12 pads on bottom + middle rows).
const QWERTY_DRUM: Record<string, number> = {
  z: 0, x: 1, c: 2, v: 3, a: 4, s: 5, d: 6, f: 7, q: 8, w: 9, e: 10, r: 11,
}

const isEditingText = () => {
  const el = document.activeElement as HTMLElement | null
  return !!el && (/^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName) || el.isContentEditable)
}

let controlsInstalled = false
export function installDesktopControls() {
  if (controlsInstalled || typeof window === 'undefined') return
  controlsInstalled = true
  document.documentElement.classList.add('desktop')

  const held = new Map<string, { trackId: string; note: number; drums: boolean }>()
  const releaseAll = () => {
    const p = project.get()
    for (const [, h] of held) {
      const tr = p.tracks.find(x => x.id === h.trackId)
      if (!tr) continue
      if (h.drums) engine.touch(tr.id, h.note, 0)
      else touchNote(tr, h.note, 0, performance.now())
    }
    held.clear()
  }

  window.addEventListener('blur', releaseAll)

  // Desktop keyboard shortcuts & live QWERTY playing
  window.addEventListener('keydown', e => {
    if (isEditingText()) return
    const key = e.key.toLowerCase()
    const mod = e.metaKey || e.ctrlKey
    const u = ui.get()
    const p = project.get()
    const inStudio = u.screen === 'studio'

    if (key === 'escape') {
      if (window.studioBack?.()) e.preventDefault()
      return
    }

    if (mod) {
      if (key === 'z' && !e.shiftKey) {
        if (inStudio && p.transport !== 'recording') { e.preventDefault(); undo() }
        return
      }
      if ((key === 'z' && e.shiftKey) || key === 'y') {
        if (inStudio && p.transport !== 'recording') { e.preventDefault(); redo() }
        return
      }
      if (key === 's') {
        if (inStudio) { e.preventDefault(); ui.set({ slot: 'save', panel: null }) }
        return
      }
      if (key === 'm') {
        if (inStudio && !u.slot && !u.trackView) { e.preventDefault(); ui.set({ mixer: !u.mixer, slot: null }) }
        return
      }
      if (key === '=' || key === '+') {
        if (inStudio) { e.preventDefault(); ui.set({ zoom: Math.min(8, u.zoom * 1.25) }) }
        return
      }
      if (key === '-') {
        if (inStudio) { e.preventDefault(); ui.set({ zoom: Math.max(0.15, u.zoom / 1.25) }) }
        return
      }
      if (key === '0') {
        if (inStudio) { e.preventDefault(); ui.set({ zoom: 1 }) }
        return
      }
      return
    }

    if (e.altKey) return

    // Global Studio transport keys
    if (key === ' ' && inStudio) {
      e.preventDefault()
      if (e.repeat) return
      if (p.transport === 'stopped') play()
      else void stop()
      return
    }
    if ((key === 'enter' || key === 'home') && inStudio && !u.slot && !u.sheet && !u.menu && !u.rename) {
      e.preventDefault()
      if (p.transport !== 'recording') rewind(gridLine())
      return
    }

    // Live QWERTY musical input when playing an instrument, sampler, or drum panel
    const playingPanel = inStudio && !u.sheet && !u.menu && !u.rename && (u.slot === 'virtualInstruments' || u.slot === 'sampler' || u.slot === 'drumMachine')
    if (playingPanel) {
      const tr = p.tracks.find(x => x.id === p.selectedTrack)
      if (tr && !tr.frozen) {
        if (e.repeat) return
        if (tr.kind === 'drums' && key in QWERTY_DRUM) {
          e.preventDefault()
          const pad = QWERTY_DRUM[key]
          held.set(key, { trackId: tr.id, note: pad, drums: true })
          engine.touch(tr.id, pad, 0.9)
          return
        }
        if ((tr.kind === 'instrument' || tr.kind === 'sampler') && key in QWERTY_MIDI) {
          e.preventDefault()
          const note = QWERTY_MIDI[key]
          held.set(key, { trackId: tr.id, note, drums: false })
          touchNote(tr, note, 0.85, performance.now())
          return
        }
      }
    }

    // Single-key Studio transport toggles when arrange view is active
    if (inStudio && !u.slot && !u.sheet && !u.menu && !u.rename) {
      if (e.repeat) return
      if (key === 'r') {
        e.preventDefault()
        if (p.transport === 'recording' || p.transport === 'countin') void stop()
        else if (p.tracks.length > 0) {
          if (p.transport === 'playing') void stop().then(record)
          else record()
        }
        return
      }
      if (key === 'm') {
        e.preventDefault()
        project.set({ metronome: !p.metronome })
        return
      }
      if (key === 'l' || key === 'c') {
        e.preventDefault()
        project.set({ cycle: !p.cycle })
        return
      }
    }
  })

  window.addEventListener('keyup', e => {
    const key = e.key.toLowerCase()
    const h = held.get(key)
    if (!h) return
    held.delete(key)
    const tr = project.get().tracks.find(x => x.id === h.trackId)
    if (!tr) return
    if (h.drums) engine.touch(tr.id, h.note, 0)
    else touchNote(tr, h.note, 0, performance.now())
  })

  // Mouse wheel & trackpad zoom (Ctrl/Cmd + wheel) + horizontal timeline scrub (Shift + wheel / deltaX)
  window.addEventListener('wheel', e => {
    const u = ui.get()
    if (u.screen !== 'studio' || u.sheet || u.menu) return
    const target = e.target as HTMLElement | null
    if (!target || !target.closest('.arr, .tv .area, .ruler')) return

    if (e.ctrlKey || e.metaKey) {
      e.preventDefault()
      const factor = Math.exp(-e.deltaY * 0.004)
      ui.set({ zoom: Math.min(8, Math.max(0.15, u.zoom * factor)) })
      return
    }

    const horiz = e.shiftKey ? (e.deltaY || e.deltaX) : (Math.abs(e.deltaX) > Math.abs(e.deltaY) ? e.deltaX : 0)
    if (Math.abs(horiz) > 0.5) {
      const tr = project.get().transport
      if (tr === 'stopped' || tr === 'playing') {
        e.preventDefault()
        seek(Math.max(0, clock.get() + horiz / Math.max(10, pps())))
      }
    }
  }, { passive: false })
}
