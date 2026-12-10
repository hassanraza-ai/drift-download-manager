# Drift Download Manager project board

Rust desktop download manager with a resumable queue and parallel HTTP transfers.

## Workflow

```mermaid
flowchart LR
    A["Paste a link or use browser capture"] --> B["Validate destination and transfer options"] --> C["Queue and download"] --> D["Resume or open the file"]
```

Paste a link or use browser capture → Validate destination and transfer options → Queue and download → Resume or open the file.

## Kanban snapshot

Updated December 10, 2026. Review links show live status. Suggested work represents priorities for consideration.

| Available on main | In review | Suggested next |
| --- | --- | --- |
| [Linux release packages](https://github.com/hassanraza-ai/drift-download-manager/releases/latest) and [browser capture guide](../README.md#capture-browser-downloads) | See [open pull requests](https://github.com/hassanraza-ai/drift-download-manager/pulls). | Verify a paused transfer survives restart and that an unsupported browser download stays in the browser. |

## Project links

[Linux installation](../README.md#install-on-linux) · [Build from source](../README.md#build-from-source)
