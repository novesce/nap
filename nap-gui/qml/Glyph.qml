import QtQuick

Canvas {
    id: icon
    property string kind
    property color ink: "#73e6c6"
    onKindChanged: requestPaint()
    onInkChanged: requestPaint()
    onPaint: {
        const c = getContext("2d")
        c.reset()
        c.scale(width/24, height/24)
        c.strokeStyle = ink
        c.fillStyle = ink
        c.lineCap = "round"
        c.lineJoin = "round"
        c.lineWidth = 1.75
        function line(coords) {
            c.beginPath()
            c.moveTo(coords[0],coords[1])
            for (let i=2;i<coords.length;i+=2) c.lineTo(coords[i],coords[i+1])
            c.stroke()
        }
        function box(x,y,w,h,r) {
            c.beginPath()
            c.roundedRect(x,y,w,h,r,r)
            c.stroke()
        }
        if (kind === "down") line([6,9,12,15,18,9])
        else if (kind === "all") {
            for(let i=0;i<4;i++) box(3+(i%2)*10,3+Math.floor(i/2)*10,7,7,2)
        } else if (kind === "headphones" || kind === "earbuds") {
            c.beginPath()
            c.arc(12,12,9,Math.PI,Math.PI*2)
            c.stroke()
            box(3,12,5,8,2)
            box(16,12,5,8,2)
        } else if (kind === "laptop") {
            box(4,5,16,12,2)
            line([2,20,22,20])
        } else if (kind === "gpu") {
            box(5,5,14,14,3)
            box(9,9,6,6,1)
            for(let i=8;i<=16;i+=4) {
                line([2,i,5,i]); line([19,i,22,i]); line([i,2,i,5]); line([i,19,i,22])
            }
        } else if (kind === "logo" || kind === "playing") {
            const heights = [3,7,10,5,8,3]
            c.lineWidth = 2.6
            for(let i=0;i<heights.length;i++) line([2+i*4,12-heights[i],2+i*4,12+heights[i]])
        } else {
            box(5,2,14,20,3)
            c.beginPath()
            c.arc(12,15,3.6,0,Math.PI*2)
            c.stroke()
            c.beginPath()
            c.arc(12,7,1.3,0,Math.PI*2)
            c.fill()
        }
    }
}
