# c2c

Receives what a camera uploads by itself, in place of Frame.io's Camera to Cloud: the protocol, and what brings a camera to it. It knows nothing of dïther, which implements its `Host`.

To find out whether a camera can be brought here, with nothing else set up:

```sh
cargo run -p c2c --example receive -- <folder>
```

It needs ports 53 and 443. Copy what it puts in `<folder>/card` to the top of a memory card, load it as the camera's root certificate, and give the address it prints as the camera's DNS server. What the camera does is printed as it does it, and what it sends is in `<folder>/photos`. If the camera refuses the certificate, try the one in `second try`, which is not limited to Frame.io's names.
