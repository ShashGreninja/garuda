# contracts/

Example input files for the **policy engine** ("contract" means the file format between the pipeline and
the engine, not a smart contract). This follows the layout proposed in `docs/PIPELINE-OUTPUT.md` §5 on
branch `docs_pipeline_output`.

| Path | Meaning |
|---|---|
| `examples/valid/*.json` | must be accepted: contact-name payee, address payee, checksummed address with the smallest amount |
| `examples/invalid/*.json` | must be rejected: old `payerAddress` shape, extra field, number amount, zero, exponent, 19 decimals, bad checksum, truncated address, ENS name, missing field, top-level array |

The pipeline checks these in `tests/test_units.py::SharedContractExamples`. The engine team can loop over
the same files in `cargo test` against `input::parse`, so a format change on only one side fails a test.
