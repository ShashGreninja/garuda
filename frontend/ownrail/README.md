# Ownrail

An Astro site for the Ethereum testnet wallet. The production build prerenders 13 routes and uses Vite to bundle the client scripts and styles.

## Run

Use Node 24 and npm from this directory.

```sh
npm ci
npm run dev
```

For the production preview, run `npm run build` followed by `npm run preview`. Open the local URL printed by Astro. Deploy the contents of `dist/` at a domain root.

## Project

- `src/pages/` contains the homepage, wallet overview, network catalogue, engineering notes and local demo guide. Dynamic Astro routes generate each network and article page at build time.
- `src/data/catalog.js` holds network claims, release status and field notes.
- `src/components/` and `src/layouts/` contain shared navigation, the network wheel, receipt illustrations and the page shell.
- `src/scripts/` implements scroll-driven coin rotation, the pull menu, network selection, opt-in sound and footer physics. All substantive content and destination links are rendered on the server during the build.
- `public/assets/` contains local fonts, licenses, original coin renders, a tiled paper texture and 25 camera angles for the hero. Regenerate the artwork with `npm run render:coins`.
- Format source with `npm run format`.

## Reference and scope

[Sweet Tape](https://sweet-tape.com/) supplied the reference for the lime-and-forest palette, curved chapter edges, pull-tab navigation, product wheel, tactile paper compositions and tossable footer. The site uses original Ethereum artwork and wallet-specific copy. The demo page provides commands for the existing local Anvil demo.

Ownrail is a working name. The [wallet feature matrix](../EthereumFoundation-active-TUI-fixes/docs/FEATURES.md) documents native test ETH on Ephemery, Sepolia, Hoodi and Anvil. Mainnet, USDC and L2 tokens are roadmap directions. The [zero-knowledge feasibility note](../research/zkapi-native-feasibility.md) describes research for inference billing.

