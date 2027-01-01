# Pele

`pele.global.js` is from the npm package [`pele`](https://www.npmjs.com/package/pele),
version 1.13.0, unchanged. It draws the Mermaid diagrams in replies; see
`src/diagram.rs`. Its license is in `LICENSE`.

To update it, in this folder:

```sh
npm pack pele@latest
tar xzf pele-*.tgz --strip-components 2 package/dist/pele.global.js
tar xzf pele-*.tgz --strip-components 1 package/LICENSE
rm pele-*.tgz
```

Then change the version above, and run `cargo test diagram`.
