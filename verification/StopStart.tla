---- MODULE StopStart ----
EXTENDS Naturals, TLC

VARIABLES phase, outputNeutral, initAttempts, stopSent

vars == <<phase, outputNeutral, initAttempts, stopSent>>

Init ==
  /\ phase = "stopped"
  /\ outputNeutral = TRUE
  /\ initAttempts = 0
  /\ stopSent = FALSE

Wake ==
  /\ phase = "stopped"
  /\ phase' = "identifying"
  /\ outputNeutral' = TRUE
  /\ initAttempts' = initAttempts + 1
  /\ UNCHANGED <<stopSent>>

Recover ==
  /\ phase = "identifying"
  /\ phase' = "stopped"
  /\ outputNeutral' = TRUE
  /\ stopSent' = TRUE
  /\ UNCHANGED <<initAttempts>>

Run ==
  /\ phase = "identifying"
  /\ phase' = "streaming"
  /\ outputNeutral' = FALSE
  /\ UNCHANGED <<initAttempts, stopSent>>

Stop ==
  /\ phase \in {"identifying", "streaming"}
  /\ phase' = "stopped"
  /\ outputNeutral' = TRUE
  /\ stopSent' = TRUE
  /\ UNCHANGED <<initAttempts>>

Next == Wake \/ Recover \/ Run \/ Stop
Spec == Init /\ [][Next]_vars

\* Bounded retries never leave streaming output non-neutral after stop.
StopNeutral == (phase = "stopped" /\ initAttempts > 0) => (outputNeutral /\ stopSent)
StreamNeedsInit == (phase = "streaming") => (initAttempts > 0)
StateConstraint == initAttempts <= 3
====
