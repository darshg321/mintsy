// Lights for the iCEBreaker: a design of boardsim for its online example.
// Five LEDs on the detachable part: a light that runs to and fro. BTN1 makes it faster, BTN2 slower, BTN3 throws a die. The green LED breathes, the
// red one is on while the button beside the USB socket is down. The serial line tells it all at 115200 baud and answers to 1, 2 and 3.
`default_nettype none

module lights (
    input  wire CLK, RX, BTN_N, BTN1, BTN2, BTN3,
    output wire TX, LEDR_N, LEDG_N, LED1, LED2, LED3, LED4, LED5
);
    localparam CLOCK = 12_000_000, BIT = CLOCK / 115_200;

    reg [23:0] time_now = 0;
    always @(posedge CLK) time_now <= time_now + 1;

    // ---- buttons: looked at every 5 ms, so that a contact that bounces counts once
    reg [2:0] seen = 0, held = 0;
    reg [15:0] wait_for = 0;
    reg [2:0] pressed = 0;
    always @(posedge CLK) begin
        pressed <= 0;
        seen <= {BTN3, BTN2, BTN1};
        wait_for <= wait_for == 0 ? 16'd59_999 : wait_for - 1;
        if (wait_for == 0) begin
            pressed <= seen & ~held;
            held <= seen;
        end
    end

    // ---- a byte from the serial line does the same as a button
    reg [2:0] line = 3'b111;
    reg [6:0] rx_count = 0;
    reg [3:0] rx_bit = 0;
    reg [7:0] rx_byte = 0;
    reg       rx_done = 0;
    always @(posedge CLK) begin
        line <= {line[1:0], RX};
        rx_done <= 0;
        if (rx_bit == 0) begin
            if (!line[2]) begin
                rx_bit <= 10;
                rx_count <= BIT / 2;
            end
        end else if (rx_count != 0) rx_count <= rx_count - 1;
        else begin
            rx_count <= BIT - 1;
            rx_bit <= rx_bit - 1;
            if (rx_bit != 1) rx_byte <= {line[2], rx_byte[7:1]};
            else rx_done <= line[2]; // the stop bit
        end
    end
    wire [2:0] typed = rx_done ? {rx_byte == "3", rx_byte == "2", rx_byte == "1"} : 3'b000;
    wire [2:0] order = pressed | typed;

    // ---- the light
    reg [2:0] speed = 3;
    reg [21:0] step = 0;
    reg [2:0] place = 0;
    reg backwards = 0;
    reg [2:0] die = 1, thrown = 0; // thrown: 0 while the light runs
    reg [27:0] shown = 0;
    always @(posedge CLK) begin
        die <= die == 6 ? 1 : die + 1;
        step <= step == 0 ? (22'd3_600_000 >> speed) : step - 1;
        if (step == 0) begin
            if (place == (backwards ? 0 : 4)) begin
                backwards <= !backwards;
                place <= backwards ? 1 : 3;
            end else place <= backwards ? place - 1 : place + 1;
        end
        if (order[0] && speed != 6) speed <= speed + 1;
        if (order[1] && speed != 0) speed <= speed - 1;
        if (shown != 0) shown <= shown - 1;
        else thrown <= 0;
        if (order[2]) begin
            thrown <= die;
            shown <= 28'd36_000_000; // three seconds
        end
        if (order[0] || order[1]) shown <= 0;
    end
    // LED5 is in the middle of the other four: the dots of a die, with all of them for a six
    reg [4:0] lit;
    always @(*) case (thrown)
        0: lit = 5'b1 << place;
        1: lit = 5'b10000;
        2: lit = 5'b00101;
        3: lit = 5'b10101;
        4: lit = 5'b01111;
        default: lit = 5'b11111;
    endcase
    assign {LED5, LED4, LED3, LED2, LED1} = lit;

    wire [7:0] ramp = time_now[23] ? ~time_now[22:15] : time_now[22:15];
    assign LEDG_N = !(time_now[14:7] < ramp);
    assign LEDR_N = BTN_N;

    // ---- one line of text for every order, and one at the start
    localparam LINES = 4, LONG = 16;
    reg [8*LONG-1:0] text [0:LINES-1];
    initial begin
        text[0] = "lights ready  \r\n";
        text[1] = "speed #       \r\n";
        text[2] = "die shows #   \r\n";
        text[3] = "              \r\n";
    end
    reg [1:0] which = 0;
    reg [4:0] left = 0;
    reg [9:0] tx = 10'h3FF;
    reg [3:0] tx_bits = 0;
    reg [6:0] tx_count = 0;
    reg [25:0] silence = 26'd2_400_000; // the bridge needs a moment after the start
    reg said = 0;
    reg [2:0] value = 0;
    reg [1:0] later = 0;
    wire [7:0] letter = text[which][8 * (left - 1) +: 8];
    always @(posedge CLK) begin
        if (silence != 0) silence <= silence - 1;
        later <= {later[0], |order};
        if (!said && silence == 0) begin
            said <= 1;
            which <= 0;
            left <= LONG;
        end else if (later[1] && left == 0) begin
            which <= thrown != 0 ? 2 : 1;
            value <= thrown != 0 ? thrown : speed;
            left <= LONG;
        end else if (tx_bits == 0 && left != 0) begin
            tx <= {1'b1, letter == "#" ? "0" + {5'b0, value} : letter, 1'b0};
            tx_bits <= 10;
            tx_count <= BIT - 1;
            left <= left - 1;
        end else if (tx_bits != 0) begin
            tx_count <= tx_count == 0 ? BIT - 1 : tx_count - 1;
            if (tx_count == 0) begin
                tx <= {1'b1, tx[9:1]};
                tx_bits <= tx_bits - 1;
            end
        end
    end
    assign TX = tx_bits == 0 || tx[0];
endmodule
