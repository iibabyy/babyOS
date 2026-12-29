#!/bin/sh
# Docker builds the executable, then the host runs QEMU.
if [ -n "$TEST_KERNEL_OUT" ]; then
    exec cp "$1" "$TEST_KERNEL_OUT"
fi

# Boot the Multiboot test executable directly, without rebuilding the GRUB ISO.
"${QEMU:-qemu-system-i386}" -kernel "$1" -m 512M -display none -no-reboot \
    -debugcon stdio -device isa-debug-exit,iobase=0xf4,iosize=0x04 &
pid=$!
(
    sleep 30 &
    timer=$!
    trap 'kill "$timer" 2>/dev/null; exit' TERM
    wait "$timer"
    echo "Kernel tests timed out" >&2
    kill "$pid"
) &
watchdog=$!
wait "$pid"
status=$?
kill "$watchdog" 2>/dev/null

# Only the explicit success write to isa-debug-exit counts as a pass.
case "$status" in
    33) exit 0 ;;
    35) exit 1 ;; # The panic handler already printed the failure.
    *) echo "QEMU exited unexpectedly (status $status)" >&2; exit 1 ;;
esac
