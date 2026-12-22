# Changelog

## Unreleased

Follows petritype-rs and petritype past 0.5.0 and 0.7.0: protocol version 4, async transition functions, a transition's status and what a net waits for as typed answers. The viewer reads protocol version 4 only, so it needs petritype-rs later than 0.5.0 and petritype later than 0.7.0.

- **A change that can break a program: names that said capacity for anything but a place's limit are renamed**, with no aliases. `Capacity` is `ThreadLimit`, its `threads` is `limit`, and `NetView::capacity` is `NetView::thread_limit`; `TOKEN_CAPACITY`, re-exported from petritype-layout, is `TOKENS_DRAWN`; `RecordSettings::capacity` is `RecordSettings::bin_limit`, the most bins the record's ring keeps, as petritype-activity's `Recorder::bin_limit`.
- **A change that can break a program: `TransitionSummary::inline` is `runs`**, a `petritype::Runs` (on a thread, inline or async), and `RemoteNet::waits_for_launch` and `waits_for_clock` are gone: what a net waits for is one answer, shown on the status line.
- **A change that can break a reader of the protocol: the viewer reads protocol version 4 alone**, and refuses a state that lacks what version 4 always sends. It reads a transition's `runs`, the failure kinds `transition_function`, `placement_function`, `net_function`, `parameter_copy` and `token_copy` (an older runner's `body` as the transition function's), `threads` in place of `capacity`, `waiting`, and `function_returned`'s `error`.
- **The status line composes what a net waits for, and a net in process's refusal of why a transition cannot launch, from the answer's fields**, the same for either source: `waiting: firing 3 of Approve waits for its launch`, `Serve: Serve is outranked by Sound (priority 5)`. Names from the net and Petri net terms are each drawn in a colour of their own, chosen in one place (`marked::colour`), and hovering the line shows the library's or runner's own words. A remote net's refusal, which comes as a sentence alone, is shown as it is.
- **While the system refuses a thread, every firable transition whose function runs on a thread waits for one**, read from the wire's `threads.refused` or the library's `Net::thread_refused`: drawn waiting and said `waiting for a thread`, in the loaded net and every net inside it, and the inspector says `the system refuses a thread`. `ThreadLimit` gains `refused` and `with_refused`, and `NetView` `thread_refused`. A remote net inside reads the thread limit from the loaded net's, which its `enabled` keeps current.
- **Async transition functions run** on the executor the program gave the net, or on Bevy's async compute task pool for a net with none; a launch no executor takes, or a wait that would block, is refused and said.
- **A net in process says its refusals, failed firings and waits in the words a runner sends**, each net named as the wire names it (`net "Ship" (nested_id 9)`), itself `the net in process`.
- **An abandoned function that went wrong as it ended is shown as a fault**, first on the status line for a moment, and the status line, tooltip and inspector say which function failed.
- **Activate waits and wakes where the library's run does**: on a clock that moves it sleeps for what is due, and it goes idle only with nothing in flight in any net of the tree.
- **A token travels the arc its event names**, in process, over a connection and in the history, and several back-arcs between one place and one transition are drawn apart.
- **A remote token's value is read again** whenever a line says it may have changed, and an answer that was in the air then is not kept.
- The inspector shows a transition's placement function, and in a page a net's row offers Descend and Panel in place of Window.

## 0.2.0, 2026-12-15

Built with petritype-rs 0.5.0 and petritype 0.7.0. What came before is in the git history.
