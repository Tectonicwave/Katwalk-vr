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

OpenReceiver ==
  /\ phase = "searching"
  /\ phase' = "identifying"
  /\ hasReceiver' = TRUE
  /\ outputNeutral' = TRUE
  /\ freshDirection' = FALSE
  /\ freshShoes' = FALSE

SampleFreshness ==
  /\ phase \in {"identifying", "streaming", "waiting"}
  /\ \E d, s \in BOOLEAN :
       /\ freshDirection' = d
       /\ freshShoes' = s
       /\ hasReceiver' = hasReceiver
       /\ IF phase = "streaming" /\ ~(d /\ s)
          THEN phase' = "waiting" /\ outputNeutral' = TRUE
          ELSE phase' = phase /\ outputNeutral' = outputNeutral

ReassignChannels ==
  /\ phase = "invalid"
  /\ phase' = "identifying"
  /\ freshDirection' = FALSE
  /\ freshShoes' = FALSE
  /\ outputNeutral' = TRUE
  /\ hasReceiver' = hasReceiver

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
  /\ phase \in {"identifying", "waiting"}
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

Next == OpenReceiver \/ SampleFreshness \/ ReassignChannels \/ Disconnect \/ ReconnectAndInit
        \/ Stream \/ Wait \/ InvalidOrientation \/ Shutdown

\* The output is never non-neutral unless both sensors are fresh and a receiver is open.
SafeOutput == (outputNeutral = FALSE) => (phase = "streaming" /\ hasReceiver /\ freshDirection /\ freshShoes)

Spec == Init /\ [][Next]_vars
====
