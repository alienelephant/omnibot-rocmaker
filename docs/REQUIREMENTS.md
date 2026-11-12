# Original requirements

The brief the project started from, kept as written. The design that answers it is [ARCHITECTURE.md](ARCHITECTURE.md).

A small omdiretional driving robot with 3 N20 micro-dc gear motors, controlled via 2 DRV8833 motor drivers from a seed studio XAIO esp32-s3. 

I need to develop a web app that will allow users to connect/login and remotely control the robots.

I want the web application written in rust, and the embedded firmware written in portable C/C++. 

The controls should be simple, like a virtual joystick that will drive the bot, there is no camera or other functionality. 

I want there to be as little lag as possible; users will be connecting over local wifi and driving the bot from a local web page, so I want the infrastructure to avoid slow or laggy protocols, but I also need to support a wide array of mobile devices (tablets and phones, android and apple).

I believe web sockets will be a better fit for the bot commands, but I need to make sure this is also secure on a local network that cannot used certs; i may hav eto rely on wifi security. 

The xaio should connect to a known wifi accesspoint, and the web app host will be connected to the same network, with a small listening service for multiple bots to connect to.

The service will maintain a connection with the bots, and send commands received from the web app. 

We need to design the command service with defense in mind, so a malicous command from a user or the web app will not damage or result in a command sent to the robot. 

Commands should be in an allow list, stricly defined, and the command server will only accept commands from a specific endpoint or process  on the same host. 

Users will only be able to send joystick directions, no actual commands, and the web app will enforce sessions or some kind of login (but we have no https, so evertyhing can be sniffed).

