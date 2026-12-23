---- MODULE ReceiverLifecycle ----
EXTENDS Naturals, TLC

VARIABLES phase, outputNeutral, freshDirection, freshShoes, hasReceiver

vars == <<phase, outputNeutral, freshDirection, freshShoes, hasReceiver>>

Phases == {"searching", "identifying", "streaming", "waiting", "invalid", "reconnecting", "stopped"}

Init ==
  /\ phase = "searching"
  /\ outputNeutral = TRUE
  /\ freshDirection = FALSE
  /\ freshShoes = FALSE
  /\ hasReceiver = FALSE

Disconnect ==
  /\ phase \in {"streaming", "waiting", "identifying"}
  /\ phase' = "reconnecting"
  /\ outputNeutral' = TRUE
  /\ freshDirection' = FALSE
  /\ freshShoes' = FALSE
  /\ hasReceiver' = FALSE

ReconnectAndInit ==
  /\ phase = "reconnecting"
  /\ phase' = "identifying"
  /\ hasReceiver' = TRUE
  /\ outputNeutral' = TRUE
  /\ UNCHANGED <<freshDirection, freshShoes>>

Stream ==
  /\ phase = "identifying"
  /\ freshDirection
  /\ freshShoes
  /\ phase' = "streaming"
  /\ outputNeutral' = FALSE
  /\ UNCHANGED <<freshDirection, freshShoes, hasReceiver>>

Wait ==
  /\ phase \in {"identifying", "streaming"}
  /\ ~(freshDirection /\ freshShoes)
  /\ phase' = "waiting"
  /\ outputNeutral' = TRUE
  /\ UNCHANGED <<freshDirection, freshShoes, hasReceiver>>

InvalidOrientation ==
  /\ phase = "streaming"
  /\ phase' = "invalid"
  /\ outputNeutral' = TRUE
  /\ freshDirection' = FALSE
  /\ UNCHANGED <<freshShoes, hasReceiver>>

Shutdown ==
  /\ phase /= "stopped"
  /\ phase' = "stopped"
  /\ outputNeutral' = TRUE
  /\ UNCHANGED <<freshDirection, freshShoes, hasReceiver>>

Next == Disconnect \/ ReconnectAndInit \/ Stream \/ Wait \/ InvalidOrientation \/ Shutdown

\* The output is never non-neutral unless both sensors are fresh and a receiver is open.
SafeOutput == (outputNeutral = FALSE) => (phase = "streaming" /\ hasReceiver /\ freshDirection /\ freshShoes)
====
