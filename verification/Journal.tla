---- MODULE Journal ----
EXTENDS Naturals, TLC

LIMIT == 2

VARIABLES queued, fault, stopping, finalized, stopped

vars == <<queued, fault, stopping, finalized, stopped>>

Init ==
  /\ queued = 0
  /\ fault = FALSE
  /\ stopping = FALSE
  /\ finalized = FALSE
  /\ stopped = FALSE

Enqueue ==
  /\ ~fault /\ ~stopping /\ queued < LIMIT
  /\ queued' = queued + 1
  /\ UNCHANGED <<fault, stopping, finalized, stopped>>

Overflow ==
  /\ ~fault /\ ~stopping /\ queued = LIMIT
  /\ fault' = TRUE
  /\ UNCHANGED <<queued, stopping, finalized, stopped>>

SetFault ==
  /\ ~fault
  /\ fault' = TRUE
  /\ UNCHANGED <<queued, stopping, finalized, stopped>>

Drain ==
  /\ queued > 0 /\ ~fault /\ ~stopped
  /\ queued' = queued - 1
  /\ UNCHANGED <<fault, stopping, finalized, stopped>>

DiscardOnFault ==
  /\ queued > 0 /\ fault /\ ~stopped
  /\ queued' = queued - 1
  /\ UNCHANGED <<fault, stopping, finalized, stopped>>

Finish ==
  /\ ~fault /\ ~finalized
  /\ finalized' = TRUE
  /\ UNCHANGED <<queued, fault, stopping, stopped>>

RequestStop ==
  /\ ~stopping
  /\ stopping' = TRUE
  /\ UNCHANGED <<queued, fault, finalized, stopped>>

WorkerStop ==
  /\ stopping /\ queued = 0 /\ ~stopped
  /\ stopped' = TRUE
  /\ UNCHANGED <<queued, fault, stopping, finalized>>

Next == Enqueue \/ Overflow \/ SetFault \/ Drain \/ DiscardOnFault \/ Finish
        \/ RequestStop \/ WorkerStop

Spec == Init /\ [][Next]_vars
FairSpec == Spec /\ WF_vars(Drain) /\ WF_vars(DiscardOnFault) /\ WF_vars(WorkerStop)

QueueBounded == queued <= LIMIT
StoppedQueueEmpty == stopped => queued = 0
FaultLatched == [][fault => fault']_vars
EnqueuesOnlyHealthy ==
  [][queued' > queued => (~fault /\ ~stopping /\ queued < LIMIT)]_vars
NoNewFinalizeAfterFault ==
  [][(fault /\ ~finalized) => ~finalized']_vars
StoppingEventuallyStops == stopping ~> stopped

====
