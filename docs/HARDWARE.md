# Graphics chips and video conversion

Swiftly Engine does not need a graphics chip. A chip only makes conversion faster: converting a file a device cannot play,
scrub previews and smaller copies. Without one the processor does the work.

Video conversion switches itself **on** only on a new server whose chip passed the test. Everywhere else it is off until an
admin switches it on (sound is always converted when an
app needs it, that costs next to nothing). Files a device can play as they are
play normally either way. Read [Does the server convert video?](FAQ.md#does-the-server-convert-video) first if you are unsure
whether you need any of this.

## Which setup do I have?

| You have | Use | Status |
|---|---|---|
| Intel with Quick Sync (most Intel desktop and NAS chips) | [vaapi-qsv.yml](compose/vaapi-qsv.yml): the device `/dev/dri` | Quick Sync tested on a NAS with an Intel chip |
| AMD graphics (VAAPI, HDR through Vulkan) | the same file | Checked by argument tests only, not on real hardware |
| NVIDIA card | [nvidia.yml](compose/nvidia.yml) and the NVIDIA Container Toolkit | Not tested on real hardware; argument tests only |
| Nothing, or you are unsure | the plain file, nothing to add | Needs no chip |

The Compose files are generated from one spec (`deploy/templates/spec.yml`); the GPU lines in them are the ones to copy.

## Intel and AMD (`/dev/dri`)

1. Check that the host has the device: `ls -l /dev/dri`. You need a file called `renderD128` (or `renderD129`, ...).
   No `/dev/dri` means the host has no graphics driver the container can use; the server then runs on the processor.
2. Add the device to the service, as in [vaapi-qsv.yml](compose/vaapi-qsv.yml):

   ```
   devices:
     - /dev/dri:/dev/dri
   ```

3. Start the container as usual (with `PUID` and `PGID`). While it is root for the first moments, the server reads the group of
   each `/dev/dri/renderD*` file and adds that group to the user it drops to. You do not write a `group_add` line.
4. Hardened setup (`user:` in the file, so the container never has root): nothing adds the group for you. Add the group id
   of the render node yourself:

   ```
   stat -c %g /dev/dri/renderD128
   ```

   and put the number under `group_add` as a quoted string (`"105"` in the example file is only an example).
5. A new server tests the chip at its first start and switches conversion on by itself. On a server that was running before,
   turn it on (below). The result is in Settings > Transcoding.

### Per platform

- **Synology**: `/dev/dri` exists only on Intel models whose DSM has the i915 driver. If `ls /dev/dri` over SSH or the Container
  Manager shows nothing, the model cannot pass a chip to containers.
- **Unraid**: the template has an optional device entry `/dev/dri`, off by default. Intel and AMD need the matching driver on
  the Unraid side; Unraid's own notes for your chip apply.
- **TrueNAS SCALE**: in "Install via YAML" add the `devices` block from the file. There is no ready-made catalog app yet,
  so no checkbox.
- **UGREEN, Portainer, CasaOS, Umbrel**: add the same `devices` lines to the compose file. Not tested on these.

## NVIDIA

1. The host needs the NVIDIA driver and the NVIDIA Container Toolkit (`nvidia-ctk`), so that Docker can hand the card over.
2. Add the lines from [nvidia.yml](compose/nvidia.yml) to the service. They set the two `NVIDIA_*` variables and ask for the
   card in a `deploy` block. Older Compose versions use `runtime: nvidia` instead of the `deploy` block; on Unraid add
   `--runtime=nvidia` under Extra Parameters.
3. Never use `privileged: true`.
4. Consumer cards allow only a few encodes at the same time. The check page says so when the limit is hit.

This path was not run on real NVIDIA hardware; if it fails, tell us what the check page showed.

## Turn transcoding on and check that it worked

1. Open **Settings > Transcoding** as an administrator.
2. Switch on **Live transcoding** (Live-Transcoding). The section **Hardware** appears below.
3. It lists each chip with the codecs it reads and writes and the method it uses (for example VAAPI or Quick Sync). Press
   **Check again** (Nochmal prüfen) to run the test once more.
4. If there is no chip, the page says "No graphics card found. The processor does the work." If the server may not open the
   device, it says to give the container access to `/dev/dri`. That is the signal to check the lines above.

The server runs this check on its own once per card: at the first start, and again when the card, its driver, the kernel,
ffmpeg or the version of the server changed, or when it may open the card only now. A second card is checked alone, what is
known of the first stays. Every other start uses the remembered result and leaves the card alone.

If the card stops responding in the check, only the format it was busy with is off, formats that had passed stay on, and
nothing more is tried on that card. The same holds when the server or the whole machine crashes in the middle of the
check; after an ordinary restart the check of that card simply starts again. The processor does the rest. **Check again**
tries everything again, also what hung before; do that after a driver update, and not while somebody needs the machine.

A card that stopped responding is never checked again on its own, not after an update of the server, ffmpeg, the kernel or
the driver either: what had passed stays on, the rest stays off until you press **Check again**. Another card in its place
is a new one and is checked.

The server writes down each step before it runs. When its cache folder is full or not writable, it does not check on its
own, the page says so, and the processor does the work. **Check again** still runs the check.

An admin can choose the card, or keep parts of the work away from it (a format it reads badly, HDR colours, the low-power encoder), with
`tuning` in `PATCH /swiftly/v1/admin/transcoding` ([API](API.md)).

The same report is available to an admin at `GET /swiftly/v1/admin/transcoding/hardware`; `POST .../hardware/test` runs the
test again. In `errors`, `gpu_hung` marks the step in which the card stopped responding, and `not_tested` the steps that were
left out after it. `cache_not_writable` marks steps that were left out because the cache folder can not be written.

## Why does the page say the server may not open the device?

- The `devices:` line is missing, or the file path is wrong.
- Hardened setup without `group_add`.
- Something else on the host blocks the device file.
