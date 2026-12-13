# nanoflash-usb-gadget

A software USB DFU device for the Linux kernel. It is a test tool of
[nanoflash](https://github.com/AlixANNERAUD/nanoflash), and it is not published to crates.io.

The program serves the DFU simulator of `nanoflash-testing` on the control endpoint of a USB
gadget. The gadget uses the kernel modules `dummy_hcd` (a virtual host controller and device
controller), `libcomposite` and `usb_f_fs` (FunctionFS). The kernel then shows the simulator as a
real USB device, and the `nanoflash` command reaches it through its native USB transport. The
script `hardware/usb-gadget/run.sh` loads the modules, runs the program and the command, checks the
result and undoes every change. The test needs root. The guide tells how to run it: [Run the
hardware tests](https://alixanneraud.github.io/nanoflash/how-to/run-hardware-tests.html).

Licence: MIT OR Apache-2.0.
