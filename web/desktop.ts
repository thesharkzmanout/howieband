// Desktop bridge for HowieBand (Tauri v2 + native Rust audio/MIDI/media backend)
// plus desktop mouse, scroll-wheel, trackpad, tooltips, and keyboard ergonomics.
import { WebPlugin } from '@capacitor/core'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { MidiPlugin } from './midi-in'
import type { Inputs, StudioPlugin } from './studio'
import {
  barSeconds, carve, choose, clock, cuts, edit, editTrack, freshId, pick,
  play, project, reach, record, redo, removeRegion, rewind, seek,
  sliceRegions, stop, ui, undo,
} from './store'
import { engine } from './engine'
import { fits, gridLine, picked, pps } from './screens/Timeline'
import { touchNote } from './packs/beats/song'
import { bx } from './packs/beats/state'
import { t as say } from './lang'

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

const isMac = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/i.test(navigator.platform || navigator.userAgent)
const MOD = isMac ? '⌘' : 'Ctrl+'

const isEditingText = () => {
  const el = document.activeElement as HTMLElement | null
  return !!el && (/^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName) || el.isContentEditable)
}

const inNoteEditor = () => {
  const u = ui.get()
  return u.screen === 'studio' && (u.slot === 'virtualInstruments' || u.slot === 'sampler') && bx.get().mode === 'midi'
}

// Region clipboard & editing helpers for desktop keyboard shortcuts
function copySelectedRegions(): boolean {
  const ids = picked()
  if (!ids.length) return false
  const p = project.get()
  const list = p.tracks.flatMap(tr => tr.regions.filter(q => ids.includes(q.id)).map(region => ({ track: tr.id, kind: tr.kind, region })))
  if (!list.length) return false
  ui.set({ clip: list[0].region, clips: list })
  return true
}

function pasteRegionsAtPlayhead(): boolean {
  const u = ui.get(), p = project.get()
  const target = p.tracks.find(tr => tr.id === p.selectedTrack) ?? p.tracks[0]
  if (!target || (!u.clip && !u.clips?.length)) return false
  const list = u.clips ?? [{ track: target.id, region: u.clip! }]
  const one = list.every(c => c.track === list[0].track) && fits(target)
  const first = Math.min(...list.map(c => c.region.start)), at = clock.get(), before = picked()
  const made = list.map(c => ({ track: one ? target.id : c.track, region: { ...c.region, id: freshId(), start: at + c.region.start - first } })).filter(c => p.tracks.some(tr => tr.id === c.track))
  if (!made.length) return false
  edit({ tracks: project.get().tracks.map(tr => { const mine = made.filter(c => c.track === tr.id).map(c => c.region); return mine.length ? { ...tr, regions: [...mine.reduce((l, m) => carve(l, m.start, m.start + reach(project.get(), m)), tr.regions), ...mine] } : tr }) })
  if (one) project.set({ selectedTrack: target.id })
  choose(made.map(c => c.region.id), before)
  return true
}

function duplicateSelectedRegions(): boolean {
  const ids = picked()
  if (!ids.length) return false
  const p = project.get()
  const list = p.tracks.flatMap(tr => tr.regions.filter(q => ids.includes(q.id)).map(region => ({ track: tr.id, region })))
  if (!list.length) return false
  const from = Math.min(...list.map(c => c.region.start))
  const to = Math.max(...list.map(c => c.region.start + reach(p, c.region)))
  const span = Math.max(gridLine(), to - from), before = ids
  const made = list.map(c => ({ track: c.track, region: { ...c.region, id: freshId(), start: c.region.start + span } }))
  edit({ tracks: project.get().tracks.map(tr => { const mine = made.filter(c => c.track === tr.id).map(c => c.region); return mine.length ? { ...tr, regions: [...mine.reduce((l, m) => carve(l, m.start, m.start + reach(project.get(), m)), tr.regions), ...mine] } : tr }) })
  choose(made.map(c => c.region.id), before)
  return true
}

function nudgeSelectedRegions(delta: number): boolean {
  const ids = picked()
  if (!ids.length) return false
  const p = project.get()
  const all = p.tracks.flatMap(tr => tr.regions).filter(r => ids.includes(r.id))
  if (!all.length) return false
  const first = Math.min(...all.map(r => r.start)), by = Math.max(-first, delta)
  if (!by) return false
  edit({ tracks: p.tracks.map(tr => tr.regions.some(r => ids.includes(r.id)) ? { ...tr, regions: tr.regions.map(r => ids.includes(r.id) ? { ...r, start: Math.max(0, r.start + by) } : r) } : tr) })
  return true
}

// Desktop hover tooltips with keyboard shortcut hints (Modern Web Guidance toolbar + tooltip)
const SHORTCUT_HINTS: Record<string, string> = {
  play: 'Space',
  pause: 'Space',
  record: 'R',
  stop: 'Space',
  rewind: 'Enter',
  undo: `${MOD}Z`,
  redo: `${MOD}Shift+Z`,
  mixer: `${MOD}M`,
  metronome: 'M',
  save: `${MOD}S`,
  exit: 'Esc',
  snap_to_grid: 'G',
  zoom_in: `${MOD}+`,
  zoom_out: `${MOD}-`,
  reset_zoom: `${MOD}0`,
  effects_screen: 'F',
  delete: 'Del',
  copy: `${MOD}C`,
  paste: `${MOD}V`,
  slice: 'S',
  loop: 'L',
  studio: `${MOD}1`,
  lyrics: `${MOD}2`,
  settings: `${MOD}3`,
  shortcuts: '?',
}

let tipId = 0
function syncTooltips() {
  const canHint = typeof HTMLButtonElement !== 'undefined' && 'interestForElement' in HTMLButtonElement.prototype && typeof CSS !== 'undefined' && CSS.supports('position-area', 'block-end')
  document.querySelectorAll<HTMLButtonElement>('button').forEach(btn => {
    const raw = (btn.getAttribute('aria-label') ?? btn.querySelector('[aria-label]')?.getAttribute('aria-label') ?? '').trim()
    if (!raw || btn.dataset.deskLabel === raw) return
    btn.dataset.deskLabel = raw
    const hint = SHORTCUT_HINTS[raw.toLowerCase().replace(/\s+/g, '_')]
    const text = hint ? `${raw} (${hint})` : raw
    if (canHint && btn.closest(':is(.topbar,.transport,.chipsbar,.desk-zoom,.ed-bar)')) {
      let id = btn.getAttribute('interestfor') ?? ''
      let pop = id ? document.getElementById(id) : null
      if (!pop) {
        id = `howie-tip-${++tipId}`
        pop = document.createElement('div')
        pop.id = id
        pop.setAttribute('popover', 'hint')
        pop.className = 'desk-tip'
        document.body.appendChild(pop)
        btn.setAttribute('interestfor', id)
      }
      pop.textContent = text
      if (hint) {
        pop.setAttribute('role', 'tooltip')
        if (!btn.hasAttribute('aria-describedby')) btn.setAttribute('aria-describedby', id)
      }
      btn.removeAttribute('title')
    } else {
      btn.title = text
    }
  })
}

// Lightweight native <dialog> cheatsheet for desktop mouse & keyboard controls
let helpDialog: HTMLDialogElement | null = null
export function toggleShortcuts() {
  if (typeof document === 'undefined') return
  if (helpDialog?.open) { helpDialog.close(); return }
  if (!helpDialog) {
    helpDialog = document.createElement('dialog')
    helpDialog.className = 'desk-keys'
    helpDialog.setAttribute('aria-label', say('Shortcuts'))
    helpDialog.addEventListener('click', e => { if (e.target === helpDialog) helpDialog?.close() })
    document.body.appendChild(helpDialog)
  }
  const rows: [string, string][] = [
    ['Space', say('Play')],
    ['R / Enter', `${say('Record')} / ${say('Rewind')}`],
    ['M / L / G', `${say('Metronome')} / ${say('Loop')} / ${say('Snap to Grid')}`],
    [`${MOD}Z / ${MOD}Shift+Z`, `${say('Undo')} / ${say('Redo')}`],
    [`${MOD}C / X / V / D`, `${say('Copy')} / ${say('Paste')} / ${say('Duplicate')}`],
    ['S / Del', `${say('Slice')} / ${say('Delete')}`],
    [`${MOD}M / F`, `${say('Mixer')} / ${say('Effects')}`],
    [`${MOD}S / ${MOD}Shift+E`, `${say('Save')} / ${say('Export')}`],
    [`${MOD}+ / - / 0`, say('Zoom')],
    ['Shift + Drag', say('Select All')],
    ['Alt + Click', say('Reset')],
  ]
  helpDialog.innerHTML = ''
  const head = document.createElement('div')
  head.className = 'desk-keys-head'
  const h2 = document.createElement('h2')
  h2.textContent = say('Shortcuts')
  const x = document.createElement('button')
  x.type = 'button'
  x.setAttribute('aria-label', say('Close'))
  x.textContent = '×'
  x.onclick = () => helpDialog?.close()
  head.append(h2, x)
  const list = document.createElement('dl')
  for (const [k, v] of rows) {
    const dt = document.createElement('dt'); dt.textContent = k
    const dd = document.createElement('dd'); dd.textContent = v
    list.append(dt, dd)
  }
  helpDialog.append(head, list)
  helpDialog.showModal()
}

let controlsInstalled = false
export function installDesktopControls() {
  if (controlsInstalled || typeof window === 'undefined') return
  controlsInstalled = true
  document.documentElement.classList.add('desktop')

  // Keep icon button tooltips synced as screens & toolbars mount
  let tipTimer = 0
  const queueTips = () => { if (!tipTimer) tipTimer = window.setTimeout(() => { tipTimer = 0; syncTooltips() }, 80) }
  const root = document.getElementById('root')
  if (root) new MutationObserver(queueTips).observe(root, { childList: true, subtree: true, attributes: true, attributeFilter: ['aria-label'] })
  queueTips()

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
    const arrange = inStudio && !u.sheet && !u.menu && !u.rename && (!u.slot || u.slot === 'regionToolbar') && !u.trackView
    const pianoRoll = inNoteEditor()

    if (key === 'escape') {
      if (helpDialog?.open) { e.preventDefault(); helpDialog.close(); return }
      if (window.studioBack?.()) e.preventDefault()
      return
    }

    if (e.key === '?' && !mod && !e.altKey) {
      e.preventDefault()
      toggleShortcuts()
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
      if (key === 'e' && e.shiftKey) {
        if (inStudio && p.tracks.length > 0) { e.preventDefault(); ui.set({ slot: 'exportAs', target: null, panel: null }) }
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
      if ((key === '1' || key === '2' || key === '3') && (u.screen === 'studio' || u.screen === 'settings')) {
        e.preventDefault()
        if (key === '1') ui.set({ screen: 'studio', trackView: null, slot: null, mini: false })
        else if (key === '2') ui.set({ screen: 'studio', trackView: null, slot: 'lyrics', mini: false })
        else ui.set({ screen: 'settings', trackView: null, slot: null, mini: false })
        return
      }
      // Arrange-view clipboard & selection shortcuts (Piano Roll handles its own)
      if (arrange && !pianoRoll && p.transport === 'stopped') {
        if (key === 'c' && copySelectedRegions()) { e.preventDefault(); return }
        if (key === 'x' && copySelectedRegions()) { e.preventDefault(); removeRegion(...picked()); ui.set({ slot: null, panel: null }); return }
        if (key === 'v' && pasteRegionsAtPlayhead()) { e.preventDefault(); return }
        if (key === 'd' && duplicateSelectedRegions()) { e.preventDefault(); return }
        if (key === 'a') {
          e.preventDefault()
          const selTr = p.tracks.find(tr => tr.id === p.selectedTrack)
          const ids = (selTr?.regions.length ? selTr.regions : p.tracks.flatMap(tr => tr.regions)).map(r => r.id)
          if (ids.length) { pick(ids); ui.set({ slot: 'regionToolbar', panel: null }) }
          return
        }
      }
      return
    }

    // Alt + Left/Right nudges selected region(s) by 1 grid step
    if (e.altKey) {
      if (arrange && !pianoRoll && p.transport === 'stopped' && (key === 'arrowleft' || key === 'arrowright')) {
        if (nudgeSelectedRegions((key === 'arrowright' ? 1 : -1) * gridLine())) e.preventDefault()
      }
      return
    }

    // Global Studio transport keys
    if (key === ' ' && inStudio) {
      e.preventDefault()
      if (e.repeat) return
      if (p.transport === 'stopped') play()
      else void stop()
      return
    }
    if ((key === 'enter' || key === 'home') && arrange) {
      e.preventDefault()
      if (p.transport !== 'recording') rewind(gridLine())
      return
    }

    // Live QWERTY musical input when playing an instrument, sampler, or drum panel
    const playingPanel = inStudio && !u.sheet && !u.menu && !u.rename && !pianoRoll && (u.slot === 'virtualInstruments' || u.slot === 'sampler' || u.slot === 'drumMachine')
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

    // Arrange-view editing, mixing, navigation & transport shortcuts
    if (arrange && !pianoRoll) {
      if ((key === 'delete' || key === 'backspace') && p.transport === 'stopped' && picked().length) {
        e.preventDefault()
        removeRegion(...picked())
        ui.set({ slot: null, panel: null })
        return
      }
      if ((key === 'arrowleft' || key === 'arrowright') && p.transport !== 'recording') {
        e.preventDefault()
        const step = e.shiftKey ? barSeconds(p) : gridLine()
        seek(Math.max(0, clock.get() + (key === 'arrowright' ? step : -step)))
        return
      }
      if ((key === 'arrowup' || key === 'arrowdown') && p.tracks.length > 1) {
        e.preventDefault()
        const idx = p.tracks.findIndex(tr => tr.id === p.selectedTrack)
        const next = Math.max(0, Math.min(p.tracks.length - 1, (idx < 0 ? 0 : idx) + (key === 'arrowdown' ? 1 : -1)))
        project.set({ selectedTrack: p.tracks[next].id, selectedRegion: null })
        if (u.slot === 'regionToolbar') ui.set({ slot: null, panel: null })
        return
      }
      if (e.repeat) return
      if (e.shiftKey && key === 'm' && p.selectedTrack) {
        e.preventDefault()
        const tr = p.tracks.find(x => x.id === p.selectedTrack)
        if (tr) editTrack(tr.id, { muted: !tr.muted })
        return
      }
      if (e.shiftKey && key === 's' && p.selectedTrack) {
        e.preventDefault()
        const tr = p.tracks.find(x => x.id === p.selectedTrack)
        if (tr) editTrack(tr.id, tr.solo ? { solo: false } : { solo: true, muted: false })
        return
      }
      if (e.shiftKey) return
      if (key === 's' && p.transport === 'stopped' && picked().length) {
        const ids = picked(), now = clock.get()
        if (p.tracks.some(tr => tr.regions.some(r => ids.includes(r.id) && cuts(p, r, now)))) {
          e.preventDefault()
          sliceRegions(ids, now)
          ui.set({ slot: null, panel: null })
          return
        }
      }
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
        ui.set({ toast: p.metronome ? 'Metronome disabled' : 'Metronome enabled' })
        return
      }
      if (key === 'l' || key === 'c') {
        e.preventDefault()
        project.set({ cycle: !p.cycle })
        return
      }
      if (key === 'g') {
        e.preventDefault()
        project.set({ snap: !p.snap })
        ui.set({ toast: `Snap to Grid is ${p.snap ? 'Off' : 'On'}` })
        return
      }
      if (key === 'f' && p.selectedTrack) {
        const tr = p.tracks.find(x => x.id === p.selectedTrack)
        if (tr && !tr.frozen) { e.preventDefault(); ui.set({ slot: 'fx' }) }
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
    if (!target || target.closest('.bx-midi') || !target.closest('.arr, .tv .area, .ruler')) return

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
