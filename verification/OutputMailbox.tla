---- MODULE OutputMailbox ----
EXTENDS Naturals, TLC

VARIABLES current, pending, written, stopping

vars == <<current, pending, written, stopping>>

Init ==
  /\ current = "none"
  /\ pending = TRUE
  /\ written = "none"
  /\ stopping = FALSE

Submit ==
  /\ ~stopping
  /\ current' = "live"
  /\ UNCHANGED <<pending, written, stopping>>

Expire ==
  /\ ~stopping
  /\ current = "live"
  /\ current' = "none"
  /\ pending' = TRUE
  /\ UNCHANGED <<written, stopping>>

NeutralCmd ==
  /\ ~stopping
  /\ current /= "none"
  /\ current' = "none"
  /\ pending' = TRUE
  /\ UNCHANGED <<written, stopping>>

DeliverNeutral ==
  /\ ~stopping
  /\ pending
  /\ pending' = FALSE
  /\ written' = "neutral"
  /\ UNCHANGED <<current, stopping>>

DeliverActive ==
  /\ ~stopping
  /\ ~pending
  /\ current = "live"
  /\ written' = "active"
  /\ UNCHANGED <<current, pending, stopping>>

Stop ==
  /\ ~stopping
  /\ stopping' = TRUE
  /\ written' = "neutral"
  /\ UNCHANGED <<current, pending>>

Next == Submit \/ Expire \/ NeutralCmd \/ DeliverNeutral \/ DeliverActive \/ Stop
Spec == Init /\ [][Next]_vars
FairSpec == Spec /\ WF_vars(DeliverNeutral)

\* A pending neutral transition is the only way to clear pending, and it writes neutral.
NeutralBeforeActive == [][(pending /\ written /= "active" /\ written' = "active") => FALSE]_vars
\* Stopping immediately forces a neutral frame.
StoppedNeutral == stopping => written = "neutral"
\* Pending neutral publication cannot starve while running.
PendingEventuallyCleared == (pending /\ ~stopping) ~> (~pending \/ stopping)

====
