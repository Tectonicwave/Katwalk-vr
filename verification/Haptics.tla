---- MODULE Haptics ----
EXTENDS Naturals, TLC

VARIABLES supported, fault, stopPending, active, timer, closed

vars == <<supported, fault, stopPending, active, timer, closed>>

Init ==
  /\ supported \in BOOLEAN
  /\ fault = FALSE
  /\ stopPending = supported
  /\ active = FALSE
  /\ timer = FALSE
  /\ closed = FALSE

StopSucceeds ==
  /\ stopPending
  /\ ~closed
  /\ stopPending' = FALSE
  /\ active' = FALSE
  /\ timer' = FALSE
  /\ UNCHANGED <<supported, fault, closed>>

StopFails ==
  /\ stopPending
  /\ ~closed
  /\ fault' = TRUE
  /\ active' = active
  /\ timer' = FALSE
  /\ UNCHANGED <<supported, stopPending, closed>>

ActivationAttempt ==
  /\ supported /\ ~fault /\ ~stopPending /\ ~active /\ ~closed
  /\ \/ (* activation write succeeds *)
       stopPending' = TRUE /\ active' = TRUE /\ timer' = TRUE /\ fault' = fault
     \/ (* activation write fails, then stop write succeeds or fails *)
       active' = FALSE /\ timer' = FALSE /\ fault' = TRUE /\ stopPending' \in BOOLEAN
  /\ UNCHANGED <<supported, closed>>

DisconnectWithStop ==
  /\ ~closed /\ stopPending
  /\ closed' = TRUE
  /\ timer' = FALSE
  /\ \/ (* motor-off write succeeds *)
       stopPending' = FALSE /\ active' = FALSE /\ fault' = fault
     \/ (* motor-off write fails; descriptor closes with no retry *)
       stopPending' = TRUE /\ active' = active /\ fault' = TRUE
  /\ UNCHANGED <<supported>>

DisconnectIdle ==
  /\ ~closed /\ ~stopPending
  /\ closed' = TRUE
  /\ timer' = FALSE
  /\ active' = FALSE
  /\ UNCHANGED <<supported, stopPending, fault>>

FinalStop ==
  /\ supported /\ ~closed
  /\ stopPending' = TRUE
  /\ UNCHANGED <<supported, closed, active, fault, timer>>

Next == StopSucceeds \/ StopFails \/ ActivationAttempt \/ DisconnectWithStop
        \/ DisconnectIdle \/ FinalStop

Spec == Init /\ [][Next]_vars
FairSpec == Spec /\ WF_vars(StopSucceeds) /\ WF_vars(StopFails)

\* Any active motor pulse keeps an outstanding motor-off obligation.
ActiveImpliesStopPending == active => stopPending
\* Once latched, a vibration write fault is never cleared in the session.
FaultLatched == [][fault => fault']_vars
\* A pulse cannot remain active forever without either stopping or latching a fault.
PulseEventuallyEnds == (active /\ timer) ~> (~active \/ fault)

====
