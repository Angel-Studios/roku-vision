' License: MIT OR Apache-2.0

sub Main()
    screen = CreateObject("roSGScreen")
    port = CreateObject("roMessagePort")
    screen.SetMessagePort(port)
    screen.CreateScene("LiveCheckScene")
    screen.Show()
    print "roku-vision live check: channel started"

    while true
        msg = wait(0, port)
        if type(msg) = "roSGScreenEvent"
            if msg.IsScreenClosed() then exit while
        end if
    end while
end sub
