# perf-overlay

A small box on top of a harry app's screen: frames a second, CPU time and memory.
For the person in front of the device, while the app runs.

```
58 fps
cpu 34%  device 61%
mem 212 MB  free 1.9 GB
```

Part of [SDV EveryWare](https://github.com/sdv-everyware).

## How it works

A harry app owns the channel its frames take from the reducer to the looper. The overlay sits in
that channel and adds its entries to the end of every frame's display list, where they are drawn
on top.

```
reducer ── frame ──► overlay ── frame + box ──► looper ──► display
```

So it needs no node in a design and no change in harry. An app with several designs gets the box
on all of them.

## Use it in an app

`Android.bp`:

```
rustlibs: ["libeveryware_perf_overlay"],
```

`main.rs`, where the app creates the looper's channel:

```rust
use everyware_perf_overlay::Config;

let (looper_tx, looper_rx) = channel();
let actions = reducer.action_tx();

// 1. the overlay takes the looper's sender, the reducer gets the overlay's
let (frames_tx, perf_overlay) = everyware_perf_overlay::insert(
    looper_tx.clone(),
    // 2. a font family the app loaded into the renderer
    Config::new("IBM Plex Mono"),
    // 3. how to ask harry for a frame
    move || {
        let _ = actions.send(Actions::Refresh);
    },
);
let reducer_thread = reducer.execute::<Presenter, _>(frames_tx, loader);

// the gesture: the app's listener behind the overlay's
looper.set_ui_event_listener(perf_overlay.listener(listener))?;
```

## Show and hide

- Five quick taps in the display's top left corner. The taps still reach the app.
- `Config { shown: true, .. }` shows it from the start.
- `perf_overlay.show(true)`, `perf_overlay.toggle()` from the app's code.

## The numbers

| Line | What it is |
|---|---|
| `58 fps` | Frames the app sent to the display in the last second. harry draws only when something changes: a still screen is `0 fps`. |
| `cpu 34%` | CPU time of the app's process, in percent of one core. `200%` is two cores busy. |
| `device 61%` | CPU time of the whole device, in percent of all cores. |
| `mem 212 MB` | Memory of the app's process that is in RAM. |
| `free 1.9 GB` | Memory the device can still give out. |

A number the process may not read is a dash.

While the box is shown, the numbers are made once a second. An app that draws shows them with its
next frame: the overlay adds no frame to what it counts. Only after a second without a frame it
asks for one, and that frame is not counted.

While the box is hidden, a frame only passes through the overlay's thread.

## Build and test

```
m libeveryware_perf_overlay
m everyware_perf_overlay_test
out/host/linux-x86/nativetest64/everyware_perf_overlay_test/everyware_perf_overlay_test
```

The tests run on the host: the numbers on texts of `/proc`, the entries, the gesture, and a
frame's way through the overlay.
