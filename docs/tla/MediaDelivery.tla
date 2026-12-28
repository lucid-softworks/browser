------------------------- MODULE MediaDelivery -------------------------
\* One video node, two distinct sources, one successful frame per request.
\* See crates/engine/src/media/delivery.rs. Each action can interleave
\* with the other thread, including between unlocking and try_send.
CONSTANT CheckPending
VARIABLES wanted, request, notify, wake, worker, ready, shown
vars == <<wanted, request, notify, wake, worker, ready, shown>>
Sources == {"A", "B"}
Empty == "-"

Init ==
    /\ wanted = Empty /\ request = Empty /\ ready = Empty /\ shown = Empty
    /\ notify = FALSE /\ wake = FALSE /\ worker = "idle"

\* Worker::sync replaces the request and clears both old pictures.
Replace ==
    /\ ~notify
    /\ wanted' \in Sources \ {wanted}
    /\ request' = wanted'
    /\ ready' = Empty /\ shown' = Empty
    /\ notify' = TRUE
    /\ UNCHANGED <<wake, worker>>

\* sync_channel(1) coalesces multiple sends into one wake.
Send ==
    /\ notify
    /\ notify' = FALSE /\ wake' = TRUE
    /\ UNCHANGED <<wanted, request, worker, ready, shown>>

Receive ==
    /\ worker = "idle" /\ wake
    /\ wake' = FALSE /\ worker' = "awake"
    /\ UNCHANGED <<wanted, request, notify, ready, shown>>

\* run takes the latest request. A redundant wake can find no work.
Take ==
    /\ worker = "awake"
    /\ worker' = IF request = Empty THEN "idle" ELSE request
    /\ request' = Empty
    /\ UNCHANGED <<wanted, notify, wake, ready, shown>>

\* Decode outside the lock. The pending check and write share one lock.
Finish ==
    /\ worker \in Sources
    /\ ready' = IF CheckPending /\ request # Empty THEN ready ELSE worker
    /\ worker' = "idle"
    /\ UNCHANGED <<wanted, request, notify, wake, shown>>

Poll ==
    /\ ~notify /\ ready # Empty
    /\ shown' = ready /\ ready' = Empty
    /\ UNCHANGED <<wanted, request, notify, wake, worker>>

Next == Replace \/ Send \/ Receive \/ Take \/ Finish \/ Poll
Spec == Init /\ [][Next]_vars
             /\ WF_vars(Send) /\ WF_vars(Receive) /\ WF_vars(Take)
             /\ WF_vars(Finish) /\ WF_vars(Poll)

NoStaleFrame == shown = Empty \/ shown = wanted
EventuallyShown == \A s \in Sources : (<>[](wanted = s)) => (<>[](shown = s))
========================================================================
