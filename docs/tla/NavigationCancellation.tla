--------------------- MODULE NavigationCancellation ---------------------
EXTENDS Integers
\* One desktop worker turn. A navigation is queued and the loop's initial
\* shutdown check has passed. Close may race with any remaining step.
CONSTANTS CheckDispatch, CheckFollow
VARIABLES phase, document, closedAt
vars == <<phase, document, closedAt>>
Open == closedAt = -1

Init == /\ phase = "waiting" /\ document = 0 /\ closedAt = -1

Close == /\ Open
         /\ closedAt' = document
         /\ UNCHANGED <<phase, document>>

\* Tab::navigate increments snapshot.document_id on entry.
Navigate(nextPhase) ==
    /\ document' = document + 1
    /\ phase' = nextPhase
    /\ UNCHANGED closedAt

Stop == /\ phase' = "done"
        /\ UNCHANGED <<document, closedAt>>

\* A command ahead of Close in the FIFO can wake a blocked receive.
Dispatch ==
    /\ phase = "waiting"
    /\ IF CheckDispatch /\ ~Open THEN Stop ELSE Navigate("loading")

\* A response can queue an immediate meta refresh even with JS stopped.
Response ==
    /\ phase = "loading"
    /\ phase' \in {"refresh", "done"}
    /\ UNCHANGED <<document, closedAt>>

Follow ==
    /\ phase = "refresh"
    /\ IF CheckFollow /\ ~Open THEN Stop ELSE Navigate("done")

Next == Close \/ Dispatch \/ Response \/ Follow
        \/ (phase = "done" /\ UNCHANGED vars)

NoNewNavigationAfterClose == Open \/ document = closedAt
========================================================================
