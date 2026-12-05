export const networks = [
  {
    slug: 'ephemery',
    name: 'Ephemery',
    coin: 'ephemery',
    color: '#ffb52e',
    status: 'Available testnet',
    headline: 'Start fresh.',
    summary:
      'Test ETH on a network that resets periodically. The wallet checks the current chain ID before it sends.',
    detail:
      'The engine accepts the Ephemery chain-ID range. A reset starts a fresh chain, so an earlier balance or receipt belongs to its original iteration.',
  },
  {
    slug: 'sepolia',
    name: 'Sepolia',
    coin: 'sepolia',
    color: '#73cfff',
    status: 'Available testnet',
    headline: 'Rehearse a payment.',
    summary: 'Try a transfer, a batch, or a recurring mandate with test ETH.',
    detail:
      'Review the resolved recipient, amount and network on the approval screen. Confirm with your keystore password, then follow the result in payment history.',
  },
  {
    slug: 'hoodi',
    name: 'Hoodi',
    coin: 'hoodi',
    color: '#ff9981',
    status: 'Available testnet',
    headline: 'Change the network.',
    summary:
      'Switch to Hoodi and exercise the same approval flow with test ETH.',
    detail:
      'Select a pinned network and a matching RPC endpoint. The engine checks the endpoint’s chain ID when switching and again before sending.',
  },
  {
    slug: 'anvil',
    name: 'Anvil',
    coin: 'ether',
    color: '#d3b9ff',
    status: 'Available locally',
    headline: 'Run it at home.',
    summary:
      'Start a disposable local chain and try the wallet with seeded payees and funds.',
    detail:
      'The repository demo starts Anvil, creates a temporary keystore, seeds example payees and launches the wallet. It needs Bash, Rust, Foundry and Python 3.',
  },
  {
    slug: 'mainnet',
    name: 'Mainnet',
    coin: 'ether',
    color: '#f9d447',
    status: 'Roadmap',
    headline: 'The main chain.',
    summary:
      'Mainnet ETH is a future direction. The current engine signs in pinned test environments.',
    detail:
      'Mainnet appears here to show the intended production network. Today’s transfer flow is available on Sepolia, Ephemery, Hoodi and local Anvil.',
  },
  {
    slug: 'tokens',
    name: 'USDC + L2s',
    coin: 'usdc',
    color: '#a6e3bc',
    status: 'Roadmap',
    headline: 'Beyond native ETH.',
    summary:
      'USDC and other ERC-20 assets on Ethereum L2 networks are future targets.',
    detail:
      'Token transfers need verified token contracts, decimals, network-specific deployments and approval amounts. The current payment implementation transfers native test ETH.',
  },
];

export const notes = [
  {
    slug: 'local-signing',
    title: 'Inside the signer',
    category: 'Architecture',
    lead: 'A payment starts with a sentence and ends with a local signature.',
    first:
      'The assistant proposes an intent. A separate policy daemon resolves the payee, evaluates per-transfer and weekly limits, and constructs the review screen from the resolved transaction.',
    second:
      'After approval, the daemon signs with the local keystore and submits through the selected endpoint. Receipts and node errors are available in local history.',
  },
  {
    slug: 'private-billing',
    title: 'A proof for private billing',
    category: 'Research',
    lead: 'Could a service verify a spending limit without learning the user’s exact balance?',
    first:
      'The proposed design uses a locally generated zero-knowledge proof to show that a prepaid balance covers an inference request. The provider could verify the bound without learning which deposit funded it.',
    second:
      'This is research for inference billing. Deposits and Ethereum transfers remain public, and a remote model provider still receives the prompt.',
  },
];
