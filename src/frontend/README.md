# Garuda

An Astro site for the Ethereum testnet wallet. The production build prerenders 13 routes and uses Vite to bundle the client scripts and styles.

## Run

Use Node 24 and npm from this directory.

```sh
npm ci
npm run dev
```

For the production preview, run `npm run build` followed by `npm run preview`. Open the local URL printed by Astro. Deploy the contents of `dist/` at a domain root.

## The installers

The bundles are shared from Google Drive. Build the Linux one with `installer/build-bundle.sh` (see the [installer guide](../installer/README.md#the-offline-bundle)), upload `garuda-RELEASE.tar`, share it with anyone who has the link, and set `linux.id` and `linux.sha256` at the top of `src/pages/demo.astro`. The ID is the part after `/file/d/` in the share link, and the hash is the first field of `garuda-RELEASE.tar.sha256`. Set `mac.id` the same way for the macOS bundle; it is set to the Apple silicon bundle in the shared Drive folder. Until an ID is set, the page says that download is coming soon.

## Project

- `src/pages/` contains the homepage, wallet overview, network catalogue, engineering notes and local demo guide. Dynamic Astro routes generate each network and article page at build time.
- `src/data/catalog.js` holds network claims, release status and field notes.
- `src/components/` and `src/layouts/` contain shared navigation, the network wheel, receipt illustrations and the page shell.
- `src/scripts/` implements scroll-driven coin rotation, the pull menu, network selection and footer physics. All substantive content and destination links are rendered on the server during the build.
- `public/assets/` contains local fonts, licenses, original coin renders, a tiled paper texture and 25 camera angles for the hero. Regenerate the artwork with `npm run render:coins`.
- Format source with `npm run format`.

## Reference and scope

[Sweet Tape](https://sweet-tape.com/) supplied the reference for the lime-and-forest palette, curved chapter edges, pull-tab navigation, product wheel, tactile paper compositions and tossable footer. The site uses original Ethereum artwork and wallet-specific copy. The demo page provides commands for the existing local Anvil demo.

The [wallet feature matrix](../docs/FEATURES.md) lists supported networks and tokens. See the [zkAPI integration notes](../docs/policy-engine/EXTENSION-CAMEL.md) for private model inference.

