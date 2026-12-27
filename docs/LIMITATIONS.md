# Limitations

[Docs index](README.md)

Known gaps in the emulated hardware. A mismatch in one of these areas may be
the emulator's fault and not the game's or the port's.

- The IPU decodes every command it has, and full-motion video plays, but it
  has been exercised against one title's movies only. `PACK` to 4-bit
  indexed output is not modelled and emits zeros.
- One controller, a DualShock 2 in port 1; port 2 reads as empty. A gamepad
  drives the buttons and both sticks; the keyboard drives the buttons only,
  so with no gamepad attached the sticks read as centred. Pressure-sensitive
  buttons report fully down or not at all, and vibration is acknowledged but
  goes nowhere.
- Memory cards respond in slot 1 only.
- A game asking for the next disc has not been tried against a real
  multi-disc title yet, though swapping mid-game works.
- VU1 has no timing model, and its microprogram runs to completion when
  kicked rather than in step with the EE.
