---- MODULE SessionTeardown ----
EXTENDS Naturals, TLC

VARIABLES phase, outputNeutral, sleepSent, stopSent, closed

vars == <<phase, outputNeutral, sleepSent, stopSent, closed>>

Init ==
  /\ phase = "active"
  /\ outputNeutral = FALSE
  /\ sleepSent = FALSE
  /\ stopSent = FALSE
  /\ closed = FALSE

BeginStop ==
  /\ phase = "active"
  /\ phase' = "stopping"
  /\ outputNeutral' = TRUE
  /\ UNCHANGED <<sleepSent, stopSent, closed>>

SendSleep ==
  /\ phase = "stopping"
  /\ ~sleepSent
  /\ sleepSent' = TRUE
  /\ UNCHANGED <<phase, outputNeutral, stopSent, closed>>

SendStop ==
  /\ phase = "stopping"
  /\ sleepSent
  /\ ~stopSent
  /\ stopSent' = TRUE
  /\ UNCHANGED <<phase, outputNeutral, sleepSent, closed>>

Finish ==
  /\ phase = "stopping"
  /\ sleepSent
  /\ stopSent
  /\ phase' = "stopped"
  /\ closed' = TRUE
  /\ UNCHANGED <<outputNeutral, sleepSent, stopSent>>

Next == BeginStop \/ SendSleep \/ SendStop \/ Finish
Spec == Init /\ [][Next]_vars

\* Output is neutral from stop request through teardown; stop is only complete after both commands.
NeutralWhileTearingDown == (phase /= "active") => outputNeutral
OrderedShutdown == (phase = "stopped") => (sleepSent /\ stopSent /\ closed)
====
